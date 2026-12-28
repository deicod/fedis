//! Remote account discovery. No HTTP route is installed.
use super::{Operation, Request, Transport};
use axum::http::{HeaderValue, header};
use openssl::pkey::PKey;
use serde::{Deserialize, de::DeserializeOwned};
use url::Url;

const PROFILE: &str = "https://www.w3.org/ns/activitystreams";
pub(super) const ACCEPT: &str = "application/activity+json, application/ld+json; profile=\"https://www.w3.org/ns/activitystreams\"";

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Transport(super::Error),
    Database,
}

#[derive(Deserialize)]
struct Record {
    subject: String,
    links: Vec<Link>,
}

#[derive(Deserialize)]
struct Link {
    rel: String,
    #[serde(rename = "type")]
    media: Option<String>,
    href: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Actor {
    id: String,
    r#type: Types,
    preferred_username: String,
    #[serde(default)]
    suspended: bool,
    public_key: Key,
    inbox: String,
    endpoints: Option<Endpoints>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Types {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Endpoints {
    shared_inbox: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Key {
    id: String,
    owner: String,
    public_key_pem: String,
}

pub(crate) fn activity(media: &mime::Mime) -> bool {
    media.essence_str() == "application/activity+json"
        || (media.essence_str() == "application/ld+json"
            && media
                .get_param("profile")
                .is_some_and(|p| p.as_str() == PROFILE))
}

pub(crate) fn valid_username(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

pub(crate) fn account<'a>(address: &'a str, local: &str) -> Result<(&'a str, &'a str), Error> {
    let (name, host) = address.split_once('@').ok_or(Error::Invalid)?;
    if !valid_username(name) || !crate::config::canonical_host(host) || host == local {
        return Err(Error::Invalid);
    }
    Ok((name, host))
}

pub(crate) fn endpoint(raw: &str) -> Result<Url, Error> {
    let u = Url::parse(raw).map_err(|_| Error::Invalid)?;
    if raw.len() > 2048
        || u.as_str() != raw
        || u.fragment().is_some()
        || u.port() == Some(0)
        || u.scheme() != "https"
        || !u.username().is_empty()
        || u.password().is_some()
        || !u.domain().is_some_and(crate::config::canonical_host)
    {
        return Err(Error::Invalid);
    }
    Ok(u)
}

pub(crate) async fn read<T: DeserializeOwned>(
    transport: &Transport,
    url: &Url,
    request: Request,
) -> Result<T, Error> {
    let finger = matches!(request, Request::Get { .. });
    let response = transport
        .send(url, Operation::Federation, url, request)
        .await
        .map_err(Error::Transport)?;
    let mut values = response.headers().get_all(header::CONTENT_TYPE).iter();
    let media = values
        .next()
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<mime::Mime>().ok())
        .ok_or(Error::Invalid)?;
    let supported = if finger {
        matches!(
            media.essence_str(),
            "application/jrd+json" | "application/json"
        )
    } else {
        activity(&media)
    };
    if response.status() != 200 || values.next().is_some() || !supported {
        return Err(Error::Invalid);
    }
    serde_json::from_slice(response.body()).map_err(|_| Error::Invalid)
}

async fn finger(
    transport: &Transport,
    address: &str,
    local: &str,
) -> Result<(String, String), Error> {
    let (_, host) = account(address, local)?;
    let mut url =
        Url::parse(&format!("https://{host}/.well-known/webfinger")).map_err(|_| Error::Invalid)?;
    url.query_pairs_mut()
        .append_pair("resource", &format!("acct:{address}"));
    let record: Record = read(
        transport,
        &url,
        Request::Get {
            accept: HeaderValue::from_static("application/jrd+json, application/json"),
        },
    )
    .await?;
    let canonical = record.subject.strip_prefix("acct:").ok_or(Error::Invalid)?;
    let mut links = record.links.into_iter().filter(|l| {
        l.rel == "self"
            && l.media
                .as_ref()
                .and_then(|s| s.parse().ok())
                .as_ref()
                .is_some_and(activity)
    });
    let href = links.next().and_then(|l| l.href).ok_or(Error::Invalid)?;
    if links.any(|l| l.href.as_ref() != Some(&href)) {
        return Err(Error::Invalid);
    }
    Ok((canonical.to_owned(), href))
}

impl Key {
    fn pem(&self) -> Result<String, Error> {
        if self.public_key_pem.len() > 4096 {
            return Err(Error::Invalid);
        }
        let public = PKey::public_key_from_pem(self.public_key_pem.as_bytes())
            .map_err(|_| Error::Invalid)?;
        if public.rsa().is_err() || !(2048..=8192).contains(&public.bits()) {
            return Err(Error::Invalid);
        }
        // Discard any extra PEM blocks.
        String::from_utf8(public.public_key_to_pem().map_err(|_| Error::Invalid)?)
            .map_err(|_| Error::Invalid)
    }
}

impl Actor {
    fn validate(&self, url: &Url, name: &str, transport: &Transport) -> Result<String, Error> {
        let types = match &self.r#type {
            Types::One(t) => std::slice::from_ref(t),
            Types::Many(ts) => ts,
        };
        let key = &self.public_key;
        if !types.iter().any(|t| {
            matches!(
                t.as_str(),
                "Person" | "Service" | "Group" | "Organization" | "Application"
            )
        }) || self.id != url.as_str()
            || !self.preferred_username.eq_ignore_ascii_case(name)
            || key.owner != self.id
            || key.id.len() > 2304
            || !key.id.strip_prefix(&self.id).is_some_and(|suffix| {
                suffix.strip_prefix('#').is_some_and(|s| !s.is_empty())
                    || (suffix == "/main-key"
                        && url.query().is_none()
                        && url
                            .path()
                            .strip_prefix("/users/")
                            .is_some_and(|user| user.eq_ignore_ascii_case(name)))
            })
            || Url::parse(&key.id)
                .ok()
                .is_none_or(|u| u.as_str() != key.id)
        {
            return Err(Error::Invalid);
        }
        let policy = transport
            .policy
            .try_read()
            .map_err(|_| Error::Transport(super::Error::Busy))?;
        for raw in [Some(self.inbox.as_str()), self.shared()]
            .into_iter()
            .flatten()
        {
            let dest = endpoint(raw)?;
            if dest.origin() != url.origin()
                || policy.check(url, &dest, Operation::Federation).is_err()
            {
                return Err(Error::Invalid);
            }
        }
        key.pem()
    }

    fn shared(&self) -> Option<&str> {
        self.endpoints.as_ref()?.shared_inbox.as_deref()
    }
}

/// Resolve name@host and return its stable account ID. No unsigned fallback.
pub async fn resolve(
    pool: &sqlx::PgPool,
    transport: &Transport,
    address: &str,
    signer: &crate::actors::Signer,
) -> Result<i64, Error> {
    let transport = &transport.for_instance(pool);
    let local: String = sqlx::query_scalar("SELECT domain FROM fedis.instance WHERE singleton")
        .fetch_one(pool)
        .await
        .map_err(|_| Error::Database)?;
    let (canonical, href) = finger(transport, address, &local).await?;
    let (name, host) = account(&canonical, &local)?;
    let url = endpoint(&href)?;
    if url.domain() != Some(host) || url.port().is_some() {
        return Err(Error::Invalid);
    }
    if canonical != address
        && finger(transport, &canonical, &local).await? != (canonical.clone(), href)
    {
        return Err(Error::Invalid);
    }
    let actor: Actor = read(
        transport,
        &url,
        Request::SignedGet {
            signer: signer.clone(),
        },
    )
    .await?;
    cache(pool, transport, &url, &actor, name, host).await
}

/// Derive both URLs from the same canonical remote status path. Inbox
/// delivery and public profile history must accept the same origin shapes.
pub(crate) fn boost_source(uri: &str, local: &str) -> Option<(Url, Url)> {
    let (actor, number) = uri.rsplit_once("/statuses/")?;
    crate::statuses::status_id(number)?;
    let author = endpoint(actor).ok()?;
    if author.domain() == Some(local) || author.port().is_some() || author.query().is_some() {
        return None;
    }
    match author.path().split('/').collect::<Vec<_>>().as_slice() {
        ["", "users", name] if !name.is_empty() => (),
        ["", "ap", "users", id] if crate::statuses::status_id(id).is_some() => (),
        _ => return None,
    }
    Some((author, endpoint(&format!("{uri}/activity")).ok()?))
}

/// A boosted post names its author by URI. Verify that author's document
/// and canonical handle independently of the server announcing the post.
pub(crate) async fn boost_author(
    pool: &sqlx::PgPool,
    transport: &Transport,
    local: &str,
    url: &Url,
    signer: &crate::actors::Signer,
) -> Result<(i64, String), Error> {
    let host = url.domain().ok_or(Error::Invalid)?;
    if host == local || url.port().is_some() {
        return Err(Error::Invalid);
    }
    let actor: Actor = read(
        transport,
        url,
        Request::SignedGet {
            signer: signer.clone(),
        },
    )
    .await?;
    if actor.id != url.as_str() || actor.suspended {
        return Err(Error::Invalid);
    }
    let handle = format!("{}@{host}", actor.preferred_username.to_ascii_lowercase());
    let (name, _) = account(&handle, local)?;
    let (canonical, href) = finger(transport, &handle, local).await?;
    if href != url.as_str() {
        return Err(Error::Invalid);
    }
    // The actor's server can delegate the account to a different domain.
    // Both WebFinger records must name this actor, with the same username.
    if !canonical.eq_ignore_ascii_case(&handle) {
        let (canonical_name, _) = account(&canonical, local)?;
        if !canonical_name.eq_ignore_ascii_case(name)
            || finger(transport, &canonical, local).await? != (canonical, href)
        {
            return Err(Error::Invalid);
        }
    }
    let id = cache(pool, transport, url, &actor, name, host).await?;
    Ok((id, handle))
}

async fn cache(
    pool: &sqlx::PgPool,
    transport: &Transport,
    url: &Url,
    actor: &Actor,
    name: &str,
    host: &str,
) -> Result<i64, Error> {
    let pem = actor.validate(url, name, transport)?;
    sqlx::query_scalar::<_, Option<i64>>("SELECT fedis.cache_origin_actor($1,$2,$3,$4,$5,$6,$7,$8)")
        .bind(&actor.id)
        .bind(&actor.preferred_username)
        .bind(host)
        .bind(&actor.public_key.id)
        .bind(pem)
        .bind(&actor.inbox)
        .bind(actor.shared())
        .bind(actor.suspended)
        .fetch_one(pool)
        .await
        .map_err(|_| Error::Database)?
        .ok_or(Error::Invalid)
}

/// Revalidate only the actor/key binding. No WebFinger or handle assignment.
pub(crate) async fn sender_key(
    transport: &Transport,
    url: &Url,
    key_stub: Option<&Url>,
    signer: crate::actors::Signer,
) -> Result<(String, String), Error> {
    // A peer may need our public key before it can answer our pending
    // request. Only the signed verification fetch may use this second slot.
    let verification = Transport {
        slot_kind: super::SlotKind::SenderKey,
        ..transport.clone()
    };
    if let Some(stub) = key_stub {
        // A key document lacks an inbox. Never use it to create a remote
        // account or to replace the key of a previously discovered actor.
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct KeyDocument {
            id: String,
            preferred_username: String,
            public_key: Key,
            #[serde(default)]
            suspended: bool,
        }
        if stub.as_str().strip_suffix("/main-key") != Some(url.as_str()) {
            return Err(Error::Invalid);
        }
        let doc: KeyDocument = read(&verification, stub, Request::SignedGet { signer }).await?;
        let key = doc.public_key;
        if doc.suspended
            || doc.id != url.as_str()
            || key.owner != doc.id
            || key.id != stub.as_str()
            || !url
                .path()
                .strip_prefix("/users/")
                .is_some_and(|name| name.eq_ignore_ascii_case(&doc.preferred_username))
        {
            return Err(Error::Invalid);
        }
        let pem = key.pem()?;
        return Ok((key.id, pem));
    }
    let actor: Actor = read(&verification, url, Request::SignedGet { signer }).await?;
    if actor.suspended {
        return Err(Error::Invalid);
    }
    let pem = actor.validate(url, &actor.preferred_username, transport)?;
    Ok((actor.public_key.id, pem))
}

/// Process a verified Update receipt. Retry if the Create is still missing
/// or a concurrent edit won the race during the signed origin read.
#[derive(Debug, PartialEq, Eq)]
pub enum Update {
    Applied,
    Ignored,
    Retry,
}

pub async fn reconcile_update(
    pool: &sqlx::PgPool,
    transport: &Transport,
    signer: &crate::actors::Signer,
    work: i64,
) -> Result<Update, Error> {
    let transport = &transport.for_instance(pool);
    let mut expected = None;
    let mut fetched = None;
    loop {
        let row: Option<(String, Option<String>, Option<i64>)> =
            sqlx::query_as("SELECT * FROM fedis.update_note($1,$2,$3)")
                .bind(work)
                .bind(expected)
                .bind(fetched.as_deref())
                .fetch_optional(pool)
                .await
                .map_err(|_| Error::Database)?;
        let Some((action, uri, version)) = row else {
            return Ok(Update::Ignored);
        };
        match action.as_str() {
            "applied" => return Ok(Update::Applied),
            "fetch" if fetched.is_none() => {
                let url = endpoint(&uri.ok_or(Error::Invalid)?)?;
                let note: serde_json::Value = read(
                    transport,
                    &url,
                    Request::SignedGet {
                        signer: signer.clone(),
                    },
                )
                .await?;
                expected = version;
                fetched = Some(note.to_string());
            }
            _ => return Ok(Update::Retry),
        }
    }
}
