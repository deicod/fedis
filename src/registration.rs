use crate::{Instance, database};
use axum::{
    Json,
    body::Bytes,
    extract::{State, rejection::BytesRejection},
    http::{HeaderMap, StatusCode, header},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use url::Url;

// One loopback process. Ignore untrusted forwarding headers and bound state
// independently of the number of addresses or client names.
#[derive(Clone, Default)]
pub(super) struct Limit(Arc<Mutex<VecDeque<Instant>>>);

impl Limit {
    pub(super) fn admit(&self, now: Instant) -> bool {
        let mut recent = self.0.lock().unwrap();
        while recent
            .front()
            .is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60))
        {
            recent.pop_front();
        }
        if recent.len() >= 10 {
            return false;
        }
        recent.push_back(now);
        true
    }
}

fn form(body: &[u8]) -> Option<Value> {
    let mut fields = json!({});
    let mut array = Vec::new();
    for (key, value) in url::form_urlencoded::parse(body) {
        if value.contains('\u{fffd}') {
            return None;
        }
        match key.as_ref() {
            "redirect_uris[]" => array.push(Value::String(value.into_owned())),
            "client_name" | "website" | "redirect_uris" | "scopes" => {
                if fields.get(key.as_ref()).is_some() {
                    return None;
                }
                fields[key.as_ref()] = Value::String(value.into_owned());
            }
            _ => {}
        }
    }
    if !array.is_empty() {
        if fields.get("redirect_uris").is_some() {
            return None;
        }
        fields["redirect_uris"] = Value::Array(array);
    }
    Some(fields)
}

pub(super) const ANDROID_CALLBACK: &str = "org.joinmastodon.android-auth://callback";

fn valid_uri(raw: &str, callback: bool) -> bool {
    // This private scheme uses an authority. Accept only the literal app URI,
    // with no path, parameters or alternate spelling. It conveys no trust.
    if callback && raw == ANDROID_CALLBACK {
        return true;
    }
    if callback && raw == "urn:ietf:wg:oauth:2.0:oob" {
        return true;
    }
    if raw.len() > 2048
        || !raw.is_ascii()
        || raw
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        || raw.contains(['#', '\\', '"', '<', '>', '`', '{', '}', '|', '^'])
        || raw.split('%').skip(1).any(|s| {
            !s.get(..2)
                .is_some_and(|v| v.bytes().all(|b| b.is_ascii_hexdigit()))
        })
    {
        return false;
    }
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    let Some((_, rest)) = raw.split_once(':') else {
        return false;
    };
    if callback && url.scheme().contains('.') && crate::config::canonical_host(url.scheme()) {
        return rest.starts_with('/') && !rest.starts_with("//") && rest.len() > 1;
    }
    let Some(authority) = rest
        .strip_prefix("//")
        .and_then(|s| s.split(['/', '?']).next())
    else {
        return false;
    };
    if authority.is_empty()
        || authority.contains(['@', '%', '*'])
        || authority.ends_with(':')
        || !url.has_host()
    {
        return false;
    }
    match url.scheme() {
        "https" => true,
        "http" => {
            !callback
                || ["127.0.0.1", "[::1]"].iter().any(|ip| {
                    authority == *ip
                        || authority
                            .strip_prefix(ip)
                            .is_some_and(|suffix| suffix.starts_with(':'))
                })
        }
        _ => false,
    }
}

struct Application<'a> {
    name: &'a str,
    website: Option<&'a str>,
    callbacks: Vec<String>,
    scopes: Vec<String>,
}

fn validate(input: &Value) -> Option<Application<'_>> {
    let name = input["client_name"].as_str()?;
    if name.trim().is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
        return None;
    }
    let website = match &input["website"] {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        Value::String(s) if valid_uri(s, false) => Some(s.as_str()),
        _ => return None,
    };
    let callbacks: Vec<String> = match &input["redirect_uris"] {
        Value::String(s) => s.lines().map(String::from).collect(),
        Value::Array(values) => values
            .iter()
            .map(|v| v.as_str().map(String::from))
            .collect::<Option<_>>()?,
        _ => return None,
    };
    if callbacks.is_empty() || callbacks.len() > 16 || !callbacks.iter().all(|s| valid_uri(s, true))
    {
        return None;
    }
    let requested = match input.get("scopes") {
        Some(v) => v.as_str()?,
        None => "read",
    };
    Some(Application {
        name,
        website,
        callbacks,
        scopes: scopes(requested)?,
    })
}

pub(super) fn scopes(requested: &str) -> Option<Vec<String>> {
    let mut scopes = vec![];
    for scope in requested.split(' ') {
        if !matches!(
            scope,
            "read"
                | "read:accounts"
                | "read:follows"
                | "read:blocks"
                | "read:mutes"
                | "read:statuses"
                | "read:search"
                | "read:filters"
                | "read:notifications"
                | "write:notifications"
                | "write"
                | "write:accounts"
                | "write:statuses"
                | "write:follows"
                | "write:blocks"
                | "write:mutes"
                | "write:media"
                | "write:reports"
                | "profile"
                | "follow"
                | "push"
                | "admin:read"
                | "admin:write"
                | "admin:read:reports"
                | "admin:write:reports"
                | "admin:read:accounts"
                | "admin:write:accounts"
                | "admin:read:domain_blocks"
                | "admin:write:domain_blocks"
                | "admin:read:email_domain_blocks"
                | "admin:write:email_domain_blocks"
                | "admin:read:appeals"
                | "admin:write:appeals"
                | "admin:read:audit"
        ) {
            return None;
        }
        if !scopes.iter().any(|s| s == scope) {
            scopes.push(scope.to_owned());
        }
    }
    Some(scopes)
}

type Error = (StatusCode, Json<Value>);

fn error(status: StatusCode) -> Error {
    (
        status,
        Json(json!({"error":status.canonical_reason().unwrap_or("Invalid request")})),
    )
}

pub(super) async fn register(
    State(instance): State<Instance>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<impl axum::response::IntoResponse, Error> {
    let body = body.map_err(|e| error(e.status()))?;
    let media = headers
        .get(header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.split(';').next())
        .unwrap_or("")
        .trim();
    let input = if media.eq_ignore_ascii_case("application/json") {
        serde_json::from_slice(&body).ok()
    } else if media.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        form(&body)
    } else {
        return Err(error(StatusCode::UNSUPPORTED_MEDIA_TYPE));
    }
    .ok_or_else(|| error(StatusCode::BAD_REQUEST))?;
    let app = validate(&input).ok_or_else(|| error(StatusCode::UNPROCESSABLE_ENTITY))?;
    if !instance.registrations.admit(Instant::now()) {
        return Err(error(StatusCode::TOO_MANY_REQUESTS));
    }

    let create = async {
        let mut connection = instance
            .pool
            .acquire()
            .await
            .map_err(|_| "database unavailable")?;
        database::check_session(&mut connection, &instance.domain).await?;
        database::applications::create(
            &mut connection,
            app.name,
            app.website,
            &app.callbacks,
            &app.scopes,
        )
        .await
    };
    let Ok(Ok(created)) = tokio::time::timeout(Duration::from_secs(3), create).await else {
        return Err(error(StatusCode::SERVICE_UNAVAILABLE));
    };
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "id": created.id.to_string(),
            "name": app.name,
            "website": app.website,
            "redirect_uris": app.callbacks,
            "redirect_uri": app.callbacks.join("\n"),
            "scopes": app.scopes,
            "client_id": created.client_id,
            "client_secret": created.client_secret(),
            "client_secret_expires_at": 0
        })),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_callbacks() {
        for callback in [
            "https://client.test/Case?x=%2F",
            "org.example.app:/callback",
            ANDROID_CALLBACK,
            "http://127.0.0.1:8000",
            "http://[::1]:8080/cb",
        ] {
            assert!(valid_uri(callback, true), "{callback}");
        }
        for callback in [
            "",
            "/relative",
            "org.example.app://callback",
            "org.joinmastodon.android-auth://callback/",
            "org.joinmastodon.android-auth://callback?x=1",
            "org.joinmastodon.android-auth://callback#fragment",
            "org.joinmastodon.android-auth://callback@other.test",
            "org.joinmastodon.android-auth://callback:443",
            "org.joinmastodon.android-auth://CALLBACK",
            "org.joinmastodon.android-auth://callback.other.test",
            "http://remote.test",
            "http://127.1",
            "http://[2001:db8::1]:8080",
            "https:///host",
            "https://user@host",
            "https://*.test",
            "https://client.test/#",
            "https://client.test/\nnext",
            "https://client.test/%zz",
            "javascript:alert(1)",
            "data:text/plain,x",
            "file:///tmp/x",
        ] {
            assert!(!valid_uri(callback, true), "{callback}");
        }
    }

    #[test]
    fn form_arrays_default_to_read() {
        let input = form(
            b"client_name=App&redirect_uris[]=https://a.test/Case&redirect_uris[]=https://b.test",
        )
        .unwrap();
        let app = validate(&input).unwrap();
        assert_eq!(app.callbacks, ["https://a.test/Case", "https://b.test"]);
        assert_eq!(app.scopes, ["read"]);
        assert!(form(b"redirect_uris[]=a&redirect_uris=b").is_none());
    }

    #[test]
    fn invalid_fields() {
        let input = json!({"client_name":"App","redirect_uris":"https://a.test"});
        for (field, value) in [
            ("client_name", json!(" ")),
            ("website", json!("javascript:bad")),
            ("redirect_uris", json!([])),
            ("redirect_uris", json!(vec!["https://a.test"; 17])),
            ("scopes", json!("")),
            ("scopes", json!(["read"])),
        ] {
            let mut invalid = input.clone();
            invalid[field] = value;
            assert!(validate(&invalid).is_none());
        }
    }

    #[test]
    fn rolling_window() {
        let limit = Limit::default();
        let start = Instant::now();
        for second in 0..10 {
            assert!(limit.clone().admit(start + Duration::from_secs(second)));
        }
        assert!(!limit.admit(start + Duration::from_secs(59)));
        assert!(limit.admit(start + Duration::from_secs(60)));
        assert!(!limit.admit(start + Duration::from_secs(60)));
    }
}
