//! Local profiles and posts have a permanent ActivityPub identity and an
//! address for people. Each follows from the other without a lookup, so an
//! answer never tells whether an account or a post exists. Only a profile with
//! a new handle needs one, because its page has the new and its identity the
//! old handle. `incoming` does that once it knows who is asking.
use crate::{incoming, web::list};
use axum::{
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use mime::Mime;
use serde_json::Value;
use std::sync::Arc;

/// `/users/alex/statuses/42` becomes `/@alex/42`.
fn page(path: &str) -> Option<String> {
    let rest = path.strip_prefix("/users/")?;
    Some(match rest.split_once("/statuses/") {
        Some((name, id)) if handle(name) && post_id(id) => format!("/@{name}/{id}"),
        None if handle(rest) => format!("/@{rest}"),
        _ => return None,
    })
}

/// `/@alex/42` becomes `/users/alex/statuses/42`.
pub(crate) fn document(path: &str) -> Option<String> {
    let rest = path.strip_prefix("/@")?;
    Some(match rest.split_once('/') {
        Some((name, id)) if handle(name) && post_id(id) => format!("/users/{name}/statuses/{id}"),
        None if handle(rest) => format!("/users/{rest}"),
        _ => return None,
    })
}

pub(crate) fn handle(name: &str) -> bool {
    (1..=30).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

fn post_id(id: &str) -> bool {
    crate::statuses::status_id(id).is_some()
}

fn local<'a>(address: &'a str, domain: &str) -> Option<&'a str> {
    address
        .strip_prefix("https://")?
        .strip_prefix(domain)
        .filter(|path| path.starts_with('/'))
}

/// The handle in either address of a local profile.
pub(crate) fn person<'a>(address: &'a str, domain: &str) -> Option<&'a str> {
    let path = local(address, domain)?;
    path.strip_prefix("/@")
        .or_else(|| path.strip_prefix("/users/"))
        .filter(|name| handle(name))
}

/// Somebody from another server, or the ID of our copy of a post by them, from
/// the address of its page here.
pub(crate) fn guest(address: &str, domain: &str) -> Option<(String, Option<i64>)> {
    let rest = local(address, domain)?.strip_prefix("/@")?;
    let (name, id) = match rest.split_once('/') {
        Some((name, id)) => (name, Some(crate::statuses::status_id(id)?)),
        None => (rest, None),
    };
    let name = name.to_ascii_lowercase();
    crate::outbound::discovery::account(&name, domain).ok()?;
    Some((name, id))
}

/// The identity of a local post from either of its addresses.
pub(crate) fn post(address: &str, domain: &str) -> Option<String> {
    let path = local(address, domain)?;
    let path = page(path).map_or_else(|| document(path), |_| Some(path.to_owned()))?;
    path.contains("/statuses/")
        .then(|| format!("https://{domain}{path}"))
}

/// Fields of a remote document that can name one of our posts. Text and web
/// links keep what their author wrote.
const REFERENCES: &[&str] = &[
    "id",
    "object",
    "inReplyTo",
    "instrument",
    "interactingObject",
    "interactionTarget",
    "quote",
    "quoteUri",
    "quoteUrl",
    "_misskey_quote",
    "href",
];

/// Replace the web address of a local post with its identity wherever a peer
/// refers to one. The importers compare identities only.
pub(crate) fn identify(document: &mut Value, domain: &str) -> bool {
    fn walk(value: &mut Value, reference: bool, domain: &str) -> bool {
        match value {
            Value::String(address) if reference && address.contains("/@") => {
                match post(address, domain) {
                    Some(identity) => {
                        *address = identity;
                        true
                    }
                    None => false,
                }
            }
            Value::Array(items) => items
                .iter_mut()
                .fold(false, |found, item| walk(item, reference, domain) | found),
            Value::Object(fields) => fields.iter_mut().fold(false, |found, (key, value)| {
                walk(value, REFERENCES.contains(&key.as_str()), domain) | found
            }),
            _ => false,
        }
    }
    walk(document, false, domain)
}

enum Reader {
    Person,
    Peer,
    Unknown,
}

/// A browser prefers HTML. Peers name an ActivityPub type, and some of them
/// accept HTML as a last resort. Equal weights leave the choice to the peer.
fn reader(headers: &HeaderMap) -> Reader {
    let (mut page, mut document) = (0.0, 0.0);
    for media in list(headers, header::ACCEPT).filter_map(|item| item.parse::<Mime>().ok()) {
        let weight = media
            .get_param("q")
            .map_or(1.0, |q| q.as_str().parse::<f32>().unwrap_or(0.0));
        match media.essence_str() {
            "text/html" | "application/xhtml+xml" => page = weight.max(page),
            "application/activity+json" | "application/ld+json" => document = weight.max(document),
            _ => (),
        }
    }
    if page > document {
        Reader::Person
    } else if document > 0.0 {
        Reader::Peer
    } else {
        Reader::Unknown
    }
}

/// Lead people from an ActivityPub address to its page and give peers the
/// document behind a page. Anybody else gets what the address stands for.
pub(crate) async fn negotiate(
    State(federation): State<Option<Arc<incoming::Service>>>,
    request: Request,
    next: Next,
) -> Response {
    let read = matches!(*request.method(), Method::GET | Method::HEAD);
    let path = request.uri().path();
    let (page, document) = (page(path), document(path));
    if !read || page.is_none() && document.is_none() {
        return next.run(request).await;
    }
    let mut response = match (page, reader(request.headers()), federation) {
        (Some(page), Reader::Person, _) => (
            StatusCode::FOUND,
            [
                (header::LOCATION, page.as_str()),
                (header::CACHE_CONTROL, "no-store"),
            ],
        )
            .into_response(),
        (None, Reader::Peer, Some(service)) if request.method() == Method::GET => {
            incoming::handle(State(service), request).await
        }
        _ => next.run(request).await,
    };
    response
        .headers_mut()
        .append(header::VARY, HeaderValue::from_static("Accept"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn both_addresses_name_the_same_target() {
        for (identity, address) in [
            ("/users/alex", "/@alex"),
            ("/users/a_1/statuses/42", "/@a_1/42"),
        ] {
            assert_eq!(page(identity).as_deref(), Some(address));
            assert_eq!(document(address).as_deref(), Some(identity));
        }
        for path in [
            "/users/",
            "/users/Alex",
            "/users/alex/",
            "/users/alex/inbox",
            "/users/alex/statuses/",
            "/users/alex/statuses/042",
            "/users/alex/statuses/-1",
            "/users/alex/statuses/99999999999999999999",
            "/users/alex/statuses/42/activity",
            "/users/alex/statuses/42/quotes/43",
            "/users/%2F%2Fevil.test",
        ] {
            assert_eq!(page(path), None, "{path}");
        }
        for path in ["/@", "/@carol@peer.test/42", "/@alex/media", "/@alex/42/"] {
            assert_eq!(document(path), None, "{path}");
        }
        let identity = "https://one.test/users/alex/statuses/42";
        for address in ["https://one.test/@alex/42", identity] {
            assert_eq!(post(address, "one.test").as_deref(), Some(identity));
            assert_eq!(person(address, "one.test"), None);
        }
        for address in ["https://one.test/@alex", "https://one.test/users/alex"] {
            assert_eq!(person(address, "one.test"), Some("alex"));
            assert_eq!(post(address, "one.test"), None);
        }
        for address in [
            "https://one.test.evil.test/@alex/42",
            "https://one.test:444/@alex/42",
            "https://one.test@evil.test/@alex/42",
            "http://one.test/@alex/42",
            "https://one.test/@alex/42?x",
        ] {
            assert_eq!(post(address, "one.test"), None, "{address}");
        }
    }

    #[test]
    fn a_page_can_show_somebody_from_another_server() {
        let found = |address| guest(address, "one.test");
        let carol = || "carol@peer.test".to_owned();
        assert_eq!(
            found("https://one.test/@Carol@peer.test"),
            Some((carol(), None))
        );
        assert_eq!(
            found("https://one.test/@carol@peer.test/42"),
            Some((carol(), Some(42)))
        );
        for address in [
            "https://one.test/@alex",
            "https://one.test/@alex/42",
            "https://one.test/@alex@one.test/42",
            "https://one.test/@carol@peer.test/media",
            "https://one.test/@carol@peer.test/42/",
            "https://one.test/@carol@peer.test/042",
            "https://one.test/@carol@evil@peer.test/42",
            "https://one.test/@carol@peer.test/42?x",
            "https://two.test/@carol@peer.test/42",
            "https://one.test.evil.test/@carol@peer.test/42",
        ] {
            assert_eq!(found(address), None, "{address}");
        }
    }

    #[test]
    fn peers_refer_to_a_post_by_either_address() {
        let address = "https://one.test/@alex/42";
        let identity = "https://one.test/users/alex/statuses/42";
        let other = "https://two.test/@alex/42";
        let document = |post: &str| {
            json!({"type":"Flag","instrument":post,"interactingObject":post,"interactionTarget":post,"object":["https://one.test/users/alex",post,{"id":post}],
            "nested":{"object":{"inReplyTo":post,"quoteUrl":post,"content":address,"url":address,
                "tag":[{"type":"Link","href":post,"name":address}],"attachment":[address]}}})
        };
        let mut given = document(address);
        assert!(identify(&mut given, "one.test"));
        assert_eq!(given, document(identity));
        for post in [identity, other] {
            let mut given = document(post);
            assert!(!identify(&mut given, "one.test"));
            assert_eq!(given, document(post));
        }
    }

    #[test]
    fn only_browsers_prefer_pages() {
        let choose = |accept: &[&str]| {
            let mut headers = HeaderMap::new();
            for value in accept {
                headers.append(header::ACCEPT, value.parse().unwrap());
            }
            match reader(&headers) {
                Reader::Person => "person",
                Reader::Peer => "peer",
                Reader::Unknown => "unknown",
            }
        };
        let activity = "application/activity+json";
        let linked = "application/ld+json; profile=\"https://www.w3.org/ns/activitystreams\"";
        for (accept, expected) in [
            (
                "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
                "person",
            ),
            ("Text/HTML", "person"),
            // Mastodon v5.0.4
            (
                &format!("{linked}, {activity}, text/html;q=0.1") as &str,
                "peer",
            ),
            (&format!("text/html, {activity}"), "peer"),
            (&format!("text/html, {activity};q=0.5"), "person"),
            (activity, "peer"),
            (linked, "peer"),
            ("*/*", "unknown"),
            ("text/html;q=0", "unknown"),
            ("application/json", "unknown"),
        ] {
            assert_eq!(choose(&[accept]), expected, "{accept}");
        }
        assert_eq!(choose(&[]), "unknown");
        assert_eq!(choose(&["text/html;q=0.1", activity]), "peer");
    }
}
