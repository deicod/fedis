pub(super) mod appeals;
pub(super) mod decisions;
pub(super) mod domains;
pub(super) mod interactions;
pub(super) mod lists;
pub(super) mod polls;
pub(crate) mod remote;
pub(super) mod reports;
use crate::{
    Instance,
    posts::{self, Audience, Publication},
    verification,
};
use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

const MAX_CHARACTERS: usize = 5_000;
const MAX_WARNING: usize = 500;
// Allow percent-encoded four-byte scalars plus metadata and attachments.
pub(super) const MAX_REQUEST_BYTES: usize = 96 * 1024;
const URL_LENGTH: usize = 23;

#[derive(Clone, Copy)]
pub(super) struct ComposerLimits {
    max_media_attachments: usize,
}

impl ComposerLimits {
    pub(super) fn new(uploads: bool) -> Self {
        Self {
            max_media_attachments: if uploads { 4 } else { 0 },
        }
    }

    pub(super) fn configuration(self) -> Value {
        let config = json!({
            "statuses": {
                "max_characters": MAX_CHARACTERS,
                "characters_reserved_per_url": URL_LENGTH,
                "max_spoiler_characters": MAX_WARNING,
                "max_media_attachments": self.max_media_attachments,
            },
            "polls": {
                "max_options": polls::MAX_OPTIONS,
                "max_characters_per_option": polls::MAX_OPTION_CHARS,
                "min_expiration": polls::MIN_EXPIRATION,
                "max_expiration": polls::MAX_EXPIRATION,
            },
        });
        #[cfg(unix)]
        if self.max_media_attachments > 0 {
            let mut config = config;
            config["media_attachments"] = crate::media::limits();
            return config;
        }
        config
    }
}

fn valid_status(text: &str) -> bool {
    // Link discounts must not bypass the revision byte bound in 0119.
    if text.len() > MAX_CHARACTERS * 4 || text.trim().is_empty() || text.contains('\0') {
        return false;
    }
    // Count each whitespace separator, including repeated spaces and newlines.
    let length: usize = text
        .split_inclusive(char::is_whitespace)
        .map(|part| {
            let word = part.trim_end();
            let count = word.chars().count();
            let link = ["https://", "http://", "xmpp:"]
                .iter()
                .any(|prefix| word.starts_with(prefix));
            usize::from(word.len() != part.len()) + if link { count.min(URL_LENGTH) } else { count }
        })
        .sum();
    length <= MAX_CHARACTERS
}

// A present policy must be a string. Null must not select a default.
fn present_policy<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    String::deserialize(input).map(Some)
}

fn quote_policy(
    native: Option<&str>,
    approval: Option<&str>,
    audience: Audience,
) -> Option<String> {
    if let (Some(left), Some(right)) = (native, approval)
        && left != right
    {
        return None;
    }
    let policy = match (approval, native) {
        (None, None | Some("manual")) => "manual",
        (None, Some("public")) => "public",
        (None, Some("nobody")) | (Some("nobody"), _) => "nobody",
        // Elk sends public even for followers-only drafts. Mastodon
        // disables quoting on non-distributable posts.
        (Some("public"), _) if matches!(audience, Audience::Public | Audience::Unlisted) => {
            "public"
        }
        (Some("public"), _) => "nobody",
        _ => return None,
    };
    Some(policy.to_owned())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    media_ids: Option<Vec<String>>,
    #[serde(default)]
    media_attributes: Vec<Attribute>,
    poll: Option<polls::Spec>,
    quoted_status_id: Option<String>,
    #[serde(default, deserialize_with = "present_policy")]
    quote_policy: Option<String>,
    #[serde(default, deserialize_with = "present_policy")]
    quote_approval_policy: Option<String>,
    in_reply_to_id: Option<String>,
    status: String,
    visibility: String,
    #[serde(default)]
    spoiler_text: String,
    #[serde(default)]
    sensitive: bool,
    language: Option<String>,
    #[serde(default)]
    recipient_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Attribute {
    id: String,
    description: Option<String>,
    focus: Option<String>,
}

fn attachments(
    limit: ComposerLimits,
    ids: Option<Vec<String>>,
    attributes: Vec<Attribute>,
    poll: bool,
) -> Option<Option<String>> {
    let Some(ids) = ids else {
        return attributes.is_empty().then_some(None);
    };
    if ids.len() > limit.max_media_attachments || (!ids.is_empty() && poll) {
        return None;
    }
    let mut items = Vec::new();
    for (index, id) in ids.iter().enumerate() {
        if ids[..index].contains(id) {
            return None;
        }
        items.push(json!({"id":status_id(id)?}));
    }
    for attr in attributes {
        let item = &mut items[ids.iter().position(|id| id == &attr.id)?];
        if item.get("description").is_some() {
            return None;
        }
        #[cfg(unix)]
        {
            item["description"] = json!(match attr.description {
                Some(text) => Some(crate::uploads::description(&text).ok()?),
                None => None,
            });
            if let Some(text) = attr.focus {
                let (x, y) = crate::uploads::focus(&text).ok()?;
                item["x"] = json!(x);
                item["y"] = json!(y);
            }
        }
        #[cfg(not(unix))]
        return None;
    }
    Some(Some(json!(items).to_string()))
}

pub(crate) fn valid_language(tag: &str) -> bool {
    let mut parts = tag.split('-');
    let primary = parts.next().unwrap_or_default();
    (2..=8).contains(&primary.len())
        && primary.bytes().all(|c| c.is_ascii_alphabetic())
        && parts.all(|part| {
            (1..=8).contains(&part.len()) && part.bytes().all(|c| c.is_ascii_alphanumeric())
        })
}

fn parse(limit: ComposerLimits, media: &str, body: &[u8]) -> Option<Publication> {
    let input: Input = if media.eq_ignore_ascii_case("application/json") {
        if body.iter().find(|c| !c.is_ascii_whitespace()) != Some(&b'{') {
            return None;
        }
        serde_json::from_slice(body).ok()?
    } else if media.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        let mut fields = json!({});
        let mut ids = vec![];
        let mut files = vec![];
        for (k, v) in url::form_urlencoded::parse(body) {
            if v.contains('\u{fffd}') || fields.get(k.as_ref()).is_some() {
                return None;
            }
            match k.as_ref() {
                "media_ids[]" => files.push(v.into_owned()),
                "recipient_ids[]" => ids.push(v.into_owned()),
                "sensitive" => fields["sensitive"] = Value::Bool(v.parse().ok()?),
                "quote_policy"
                | "quote_approval_policy"
                | "quoted_status_id"
                | "in_reply_to_id"
                | "status"
                | "visibility"
                | "language"
                | "spoiler_text" => fields[k.as_ref()] = Value::String(v.into_owned()),
                _ => return None,
            }
        }
        if !files.is_empty() {
            fields["media_ids"] = json!(files);
        }
        fields["recipient_ids"] = json!(ids);
        serde_json::from_value(fields).ok()?
    } else {
        return None;
    };
    if !valid_status(&input.status)
        || input.spoiler_text.chars().count() > MAX_WARNING
        || input.spoiler_text.contains('\0')
        || input.recipient_ids.len() > 64
    {
        return None;
    }
    if input
        .language
        .as_deref()
        .is_some_and(|tag| !valid_language(tag))
    {
        return None;
    }
    let mut recipients = vec![];
    for raw in input.recipient_ids {
        let id = raw.parse::<i64>().ok()?;
        if id <= 0 || raw != id.to_string() || recipients.contains(&id) {
            return None;
        }
        recipients.push(id);
    }
    let audience = match input.visibility.as_str() {
        "public" if recipients.is_empty() => Audience::Public,
        "unlisted" if recipients.is_empty() => Audience::Unlisted,
        "private" => Audience::Followers,
        // Without IDs the names in the text decide. fedis.publish resolves them.
        "direct" => Audience::Direct,
        _ => return None,
    };
    Some(Publication {
        attachments: attachments(
            limit,
            input.media_ids,
            input.media_attributes,
            input.poll.is_some(),
        )?,
        poll: match input.poll {
            Some(spec) => Some(spec.encode()?),
            None => None,
        },
        quoted: match input.quoted_status_id {
            Some(raw) => Some(status_id(&raw)?),
            None => None,
        },
        policy: quote_policy(
            input.quote_policy.as_deref(),
            input.quote_approval_policy.as_deref(),
            audience,
        )?,
        parent: match input.in_reply_to_id {
            Some(raw) => Some(status_id(&raw)?),
            None => None,
        },
        source: input.status,
        warning: input.spoiler_text,
        sensitive: input.sensitive,
        language: input.language,
        audience,
        recipients,
    })
}

pub(super) fn error(status: StatusCode) -> Response {
    let cache = [(header::CACHE_CONTROL, "no-store")];

    (
        status,
        cache,
        Json(json!({"error":status.canonical_reason()})),
    )
        .into_response()
}

// The code fedis.publish raises if a private mention names somebody unknown.
fn unknown_name<T>(result: &Result<Result<T, sqlx::Error>, tokio::time::error::Elapsed>) -> bool {
    matches!(result, Ok(Err(sqlx::Error::Database(e))) if e.code().as_deref() == Some("FD003"))
}

pub(super) async fn create(
    axum::Extension(limit): axum::Extension<ComposerLimits>,
    axum::Extension(federation): axum::Extension<Option<Arc<crate::incoming::Service>>>,
    State(instance): State<Instance>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let profile =
        verification::profile(&instance, headers.clone(), &["write", "write:statuses"]).await?;
    let cache = [(header::CACHE_CONTROL, "no-store")];
    let invalid = || error(StatusCode::UNPROCESSABLE_ENTITY);
    let mut keys = headers.get_all("idempotency-key").iter();
    let key = keys
        .next()
        .map(|v| v.to_str())
        .transpose()
        .map_err(|_| invalid())?;
    if keys.next().is_some()
        || key.is_some_and(|s| s.trim().is_empty() || s.len() > 255 || s.contains(','))
    {
        return Err(invalid());
    }
    let media = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .ok_or_else(invalid)?;
    let mut post = parse(limit, media.trim(), &body).ok_or_else(invalid)?;
    crate::tracking::source(&mut post.source);
    crate::abuse::Attempt::post(&post.source, post.recipients.len())
        .local(&instance, &profile.digest)
        .await?;
    let publish = || {
        tokio::time::timeout(
            Duration::from_secs(3),
            posts::publish(&instance, &profile, key, &post),
        )
    };
    let mut result = publish().await;
    // The first attempt has checked permissions and the retry key. Only then
    // ask other servers about people they may know.
    if unknown_name(&result)
        && let Some(service) = &federation
        && service.introduce(&post.source).await
    {
        result = publish().await;
    }
    if unknown_name(&result) {
        let reason = "A private mention must name people this server can find. Nothing was sent.";
        let status = StatusCode::UNPROCESSABLE_ENTITY;
        return Err((status, cache, Json(json!({"error":reason}))).into_response());
    }
    match result {
        Ok(Ok(status)) => Ok((cache, Json(status)).into_response()),
        Ok(Err(sqlx::Error::Database(e))) => Err(error(match e.code().as_deref() {
            Some("42501") => StatusCode::FORBIDDEN,
            Some("22023") => StatusCode::UNPROCESSABLE_ENTITY,
            _ => StatusCode::SERVICE_UNAVAILABLE,
        })),
        _ => Err(error(StatusCode::SERVICE_UNAVAILABLE)),
    }
}

pub(super) async fn decide_quote(
    State(instance): State<Instance>,
    axum::extract::Path((raw, action)): axum::extract::Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let profile = verification::profile(&instance, headers, &["write", "write:statuses"]).await?;
    let missing = || error(StatusCode::NOT_FOUND);
    let id = status_id(&raw).ok_or_else(missing)?;
    let decision = match action.as_str() {
        "approve" => "accepted",
        "deny" => "denied",
        "revoke" => "revoked",
        _ => return Err(missing()),
    };
    let unavailable = || error(StatusCode::SERVICE_UNAVAILABLE);
    let update = async {
        let mut conn = instance.pool.acquire().await.map_err(|_| unavailable())?;
        crate::database::check_session(&mut conn, &instance.domain)
            .await
            .map_err(|_| unavailable())?;
        sqlx::query_scalar::<_, bool>("SELECT fedis.decide_quote($1,$2,$3)")
            .bind(profile.digest.as_slice())
            .bind(id)
            .bind(decision)
            .fetch_one(&mut *conn)
            .await
            .map_err(|_| unavailable())
    };
    if !tokio::time::timeout(Duration::from_secs(3), update)
        .await
        .map_err(|_| unavailable())??
    {
        return Err(missing());
    }
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        // Statuses use the name of the reference for a denied quote.
        Json(json!({"state": if decision == "denied" { "rejected" } else { decision }})),
    )
        .into_response())
}

pub(crate) fn status_id(raw: &str) -> Option<i64> {
    raw.parse::<i64>()
        .ok()
        .filter(|n| *n > 0 && n.to_string() == raw)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    media_ids: Option<Vec<String>>,
    #[serde(default)]
    media_attributes: Vec<Attribute>,
    poll: Option<polls::Spec>,
    status: String,
}

fn edit_text(headers: &HeaderMap, body: &[u8]) -> Option<Edit> {
    let media = headers
        .get(header::CONTENT_TYPE)?
        .to_str()
        .ok()?
        .split(';')
        .next()?
        .trim();
    let edit = if media.eq_ignore_ascii_case("application/json") {
        if body.iter().find(|c| !c.is_ascii_whitespace()) != Some(&b'{') {
            return None;
        }
        serde_json::from_slice::<Edit>(body).ok()?
    } else if media.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        let mut fields = url::form_urlencoded::parse(body);
        let (key, value) = fields.next()?;
        if key != "status" || fields.next().is_some() || value.contains('\u{fffd}') {
            return None;
        }
        Edit {
            status: value.into_owned(),
            media_ids: None,
            media_attributes: vec![],
            poll: None,
        }
    } else {
        return None;
    };
    valid_status(&edit.status).then_some(edit)
}

pub(super) async fn edit(
    axum::Extension(limit): axum::Extension<ComposerLimits>,
    State(instance): State<Instance>,
    axum::extract::Path(raw): axum::extract::Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    mutate(instance, raw, headers, Some((limit, body))).await
}

pub(super) async fn delete(
    State(instance): State<Instance>,
    axum::extract::Path(raw): axum::extract::Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    mutate(instance, raw, headers, None).await
}

async fn mutate(
    instance: Instance,
    raw: String,
    headers: HeaderMap,
    edit: Option<(ComposerLimits, Bytes)>,
) -> Result<Response, Response> {
    let profile =
        verification::profile(&instance, headers.clone(), &["write", "write:statuses"]).await?;
    let id = status_id(&raw).ok_or_else(|| error(StatusCode::NOT_FOUND))?;
    let query = if let Some((limit, body)) = edit {
        let mut edit =
            edit_text(&headers, &body).ok_or_else(|| error(StatusCode::UNPROCESSABLE_ENTITY))?;
        crate::tracking::source(&mut edit.status);
        crate::abuse::Attempt::post(&edit.status, 0)
            .local(&instance, &profile.digest)
            .await?;
        let files = attachments(
            limit,
            edit.media_ids,
            edit.media_attributes,
            edit.poll.is_some(),
        )
        .ok_or_else(|| error(StatusCode::UNPROCESSABLE_ENTITY))?;
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT fedis.edit_status($1,$2,$3,$4::text::jsonb,$5::text::jsonb)",
        )
        .bind(id)
        .bind(profile.digest.as_slice())
        .bind(edit.status)
        .bind(match edit.poll {
            Some(spec) => Some(
                spec.encode()
                    .ok_or_else(|| error(StatusCode::UNPROCESSABLE_ENTITY))?,
            ),
            None => None,
        })
        .bind(files)
    } else {
        sqlx::query_scalar::<_, Option<String>>("SELECT fedis.delete_status($1,$2)")
            .bind(id)
            .bind(profile.digest.as_slice())
    };
    let update = async {
        let mut conn = instance.pool.acquire().await?;
        crate::database::check_session(&mut conn, &instance.domain)
            .await
            .map_err(|e| sqlx::Error::Protocol(e.into()))?;
        query.fetch_one(&mut *conn).await
    };
    match tokio::time::timeout(Duration::from_secs(3), update).await {
        Ok(Ok(Some(payload))) => Ok((
            [
                (header::CACHE_CONTROL, "no-store"),
                (header::CONTENT_TYPE, "application/json"),
            ],
            payload,
        )
            .into_response()),
        Ok(Ok(None)) => Err(error(StatusCode::NOT_FOUND)),
        Ok(Err(sqlx::Error::Database(e))) => Err(error(match e.code().as_deref() {
            Some("42501") => StatusCode::FORBIDDEN,
            Some("22023") => StatusCode::UNPROCESSABLE_ENTITY,
            _ => StatusCode::SERVICE_UNAVAILABLE,
        })),
        _ => Err(error(StatusCode::SERVICE_UNAVAILABLE)),
    }
}

enum Read {
    Status,
    History(bool),
    Context,
}

pub(super) async fn context(
    axum::Extension(service): axum::Extension<Option<std::sync::Arc<crate::incoming::Service>>>,
    State(instance): State<Instance>,
    axum::extract::Path(raw): axum::extract::Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    read(instance, raw, headers, Read::Context, service.as_deref()).await
}

pub(super) async fn show(
    axum::Extension(service): axum::Extension<Option<std::sync::Arc<crate::incoming::Service>>>,
    State(instance): State<Instance>,
    axum::extract::Path(raw): axum::extract::Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    read(instance, raw, headers, Read::Status, service.as_deref()).await
}

pub(super) async fn history(
    axum::extract::RawQuery(query): axum::extract::RawQuery,
    State(instance): State<Instance>,
    axum::extract::Path(raw): axum::extract::Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let filter = StatusFilter::parse(query.as_deref().unwrap_or_default(), false)
        .ok_or_else(|| error(StatusCode::BAD_REQUEST))?;
    read(instance, raw, headers, Read::History(filter.quotes), None).await
}

async fn read(
    instance: Instance,
    raw: String,
    headers: HeaderMap,
    mode: Read,
    service: Option<&crate::incoming::Service>,
) -> Result<Response, Response> {
    let digest = if headers.contains_key(header::AUTHORIZATION) {
        Some(
            verification::profile(&instance, headers, &["read", "read:statuses"])
                .await?
                .digest,
        )
    } else {
        None
    };
    let cache = [(header::CACHE_CONTROL, "no-store")];
    let missing = || error(StatusCode::NOT_FOUND);
    let id = status_id(&raw).ok_or_else(missing)?;
    if matches!(mode, Read::Context)
        && let (Some(service), Some(token)) = (service, digest.as_ref())
    {
        let _ = tokio::time::timeout(
            Duration::from_secs(6),
            remote::replies(&instance, service, id, token),
        )
        .await;
    }
    let single = matches!(mode, Read::Status);
    match tokio::time::timeout(Duration::from_secs(3), lookup(&instance, id, digest, mode)).await {
        Ok(Ok(Some(mut status))) => {
            if single && let Some(service) = service {
                remote::enrich(
                    service,
                    &instance,
                    std::slice::from_mut(&mut status),
                    if digest.is_some() {
                        remote::Fetch::All
                    } else {
                        remote::Fetch::Cached
                    },
                )
                .await;
            }
            Ok((cache, Json(status)).into_response())
        }
        Ok(Ok(None)) => Err(missing()),
        _ => Err(error(StatusCode::SERVICE_UNAVAILABLE)),
    }
}

async fn lookup(
    instance: &Instance,
    id: i64,
    digest: Option<[u8; 32]>,
    mode: Read,
) -> Result<Option<Value>, sqlx::Error> {
    let mut conn = instance.pool.acquire().await?;
    crate::database::check_session(&mut conn, &instance.domain)
        .await
        .map_err(|e| sqlx::Error::Protocol(e.into()))?;
    if matches!(mode, Read::Context) {
        use sqlx::Row;
        let rows = sqlx::query("SELECT * FROM fedis.thread($1,$2)")
            .bind(id)
            .bind(digest.as_ref().map(|d| d.as_slice()))
            .fetch_all(&mut *conn)
            .await?;
        let mut root = false;
        let mut ancestors = vec![];
        // SQL bounds the search breadth first. Return each visible branch
        // together so a flat client sees replies next to their parent.
        let mut children = std::collections::HashMap::<String, Vec<Value>>::new();
        for row in rows {
            let Some(status) = render(&row, digest.is_some(), false)? else {
                return Ok(None);
            };
            match row.try_get::<&str, _>("direction")? {
                "root" => root = true,
                "ancestors" => ancestors.push(status),
                "descendants" => {
                    let Some(parent) = status["in_reply_to_id"].as_str() else {
                        return Ok(None);
                    };
                    children.entry(parent.to_owned()).or_default().push(status);
                }
                _ => return Ok(None),
            }
        }
        let mut descendants = vec![];
        let mut stack = children.remove(&id.to_string()).unwrap_or_default();
        stack.reverse();
        while let Some(status) = stack.pop() {
            if let Some(branch) = status["id"].as_str().and_then(|key| children.remove(key)) {
                stack.extend(branch.into_iter().rev());
            }
            descendants.push(status);
        }
        return Ok(root.then(|| json!({"ancestors":ancestors,"descendants":descendants})));
    }
    let history = matches!(mode, Read::History(_));
    let Some(row) = sqlx::query(if history {
        "SELECT * FROM fedis.status_history($1,$2)"
    } else {
        "SELECT * FROM fedis.status_lookup($1,$2)"
    })
    .bind(id)
    .bind(digest.as_ref().map(|d| d.as_slice()))
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    let mut result = render(&row, digest.is_some(), history)?;
    if matches!(mode, Read::History(true))
        && let Some(Value::Array(versions)) = &mut result
    {
        for version in versions {
            version["quote"] = Value::Null;
        }
    }
    Ok(result)
}

pub(crate) fn render(
    row: &sqlx::postgres::PgRow,
    authenticated: bool,
    history: bool,
) -> Result<Option<Value>, sqlx::Error> {
    use sqlx::Row;
    let author = row.try_get("author")?;
    let audience = match row.try_get::<&str, _>("audience_name")? {
        "public" => Audience::Public,
        "unlisted" => Audience::Unlisted,
        "followers" => Audience::Followers,
        "direct" => Audience::Direct,
        "limited" => Audience::Limited,
        _ => return Ok(None),
    };
    let reader = match row.try_get("viewer")? {
        Some(account_id) => Some(posts::Reader {
            account_id,
            explicit_recipient: row.try_get("addressed")?,
            active_follow: row.try_get("following")?,
            blocked_either_way: row.try_get("blocked")?,
            read_followers_only: row.try_get("followers_access")?,
            read_direct: row.try_get("direct_access")?,
        }),
        None => None,
    };
    if authenticated != reader.is_some() || !posts::can_read(author, audience, reader) {
        return Ok(None);
    }
    let mut status: Value = serde_json::from_str(row.try_get("payload")?)
        .map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
    crate::tracking::filter(&mut status);
    if history {
        return Ok(Some(status));
    }
    status["visibility"] = json!(match audience {
        Audience::Public => "public",
        Audience::Unlisted => "unlisted",
        Audience::Followers | Audience::Limited => "private",
        Audience::Direct => "direct",
    });
    Ok(Some(status))
}

pub(super) async fn tag(
    State(instance): State<Instance>,
    axum::extract::Path(name): axum::extract::Path<String>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    if name.contains('\0') || name.len() > 1024 {
        return Err(error(StatusCode::BAD_REQUEST));
    }
    feed(instance, headers, query, None, Some(name), None).await
}

pub(super) async fn follow_requests(
    State(instance): State<Instance>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    use crate::pagination::{Cursor, Request};

    let profile =
        verification::profile(&instance, headers, &["read", "read:follows", "follow"]).await?;
    let request = Request::parse(query.as_deref().unwrap_or_default())
        .ok_or_else(|| error(StatusCode::BAD_REQUEST))?;
    let unavailable = || error(StatusCode::SERVICE_UNAVAILABLE);
    let endpoint = url::Url::parse(&format!(
        "https://{}/api/v1/follow_requests",
        instance.domain
    ))
    .map_err(|_| unavailable())?;
    let load = async {
        let mut conn = instance
            .pool
            .acquire()
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        crate::database::check_session(&mut conn, &instance.domain)
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        let mut page = request
            .page(async move |scan| {
                let rows = sqlx::query_as::<_, (i64, Option<String>)>(
                    "SELECT * FROM fedis.follow_requests($1,$2,$3,$4,$5)",
                )
                .bind(profile.digest.as_slice())
                .bind(scan.above.map_or(0, Cursor::get))
                .bind(scan.below.map(Cursor::get))
                .bind(scan.ascending)
                .bind(scan.limit as i32)
                .fetch_all(&mut *conn)
                .await
                .map_err(|err| {
                    match err.as_database_error().and_then(|e| e.code()).as_deref() {
                        Some("42501") => StatusCode::FORBIDDEN,
                        _ => StatusCode::SERVICE_UNAVAILABLE,
                    }
                })?;
                rows.into_iter()
                    .map(|(id, body)| {
                        let failed = StatusCode::SERVICE_UNAVAILABLE;
                        let mut account = body
                            .as_deref()
                            .map(serde_json::from_str)
                            .transpose()
                            .map_err(|_| failed)?;
                        if let Some(value) = &mut account {
                            crate::search::directory::complete_account(value).ok_or(failed)?;
                        }
                        Ok::<_, StatusCode>((Cursor::new(id).ok_or(failed)?, account))
                    })
                    .collect()
            })
            .await
            .map_err(|err| match err {
                crate::pagination::PageError::Source(status) => status,
                crate::pagination::PageError::InvalidBatch => StatusCode::SERVICE_UNAVAILABLE,
            })?;
        crate::profiles::decorate(&instance, &mut page.items).await;
        Ok(page)
    };
    let page = tokio::time::timeout(Duration::from_secs(3), load)
        .await
        .map_err(|_| unavailable())?
        .map_err(error)?;
    page_response(page, endpoint, false)
}

pub(super) async fn followed_tags(
    State(instance): State<Instance>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    use crate::pagination::{Cursor, Request};

    let profile =
        verification::profile(&instance, headers, &["read", "read:follows", "follow"]).await?;
    let request = Request::parse(query.as_deref().unwrap_or_default())
        .ok_or_else(|| error(StatusCode::BAD_REQUEST))?;
    let unavailable = || error(StatusCode::SERVICE_UNAVAILABLE);
    let endpoint = url::Url::parse(&format!("https://{}/api/v1/followed_tags", instance.domain))
        .map_err(|_| unavailable())?;
    let load = async {
        let mut conn = instance.pool.acquire().await.map_err(|_| ())?;
        crate::database::check_session(&mut conn, &instance.domain)
            .await
            .map_err(|_| ())?;
        request
            .page(async move |scan| {
                let rows = sqlx::query_as::<_, (i64, String)>(
                    "SELECT * FROM fedis.followed_tags($1,$2,$3,$4,$5)",
                )
                .bind(profile.digest.as_slice())
                .bind(scan.above.map_or(0, Cursor::get))
                .bind(scan.below.map(Cursor::get))
                .bind(scan.ascending)
                .bind(scan.limit as i32)
                .fetch_all(&mut *conn)
                .await
                .map_err(|_| ())?;
                rows.into_iter()
                    .map(|(id, name)| {
                        let url =
                            url::Url::parse(&format!("https://{}/tags/{name}", instance.domain))
                                .map_err(|_| ())?;
                        let tag = json!({
                            "id": name, "name": name, "url": url.as_str(),
                            "history": [], "following": true, "featuring": false
                        });
                        Ok::<_, ()>((Cursor::new(id).ok_or(())?, Some(tag)))
                    })
                    .collect()
            })
            .await
            .map_err(|_| ())
    };
    let page = tokio::time::timeout(Duration::from_secs(3), load)
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
    page_response(page, endpoint, false)
}

pub(super) fn tag_follow(adding: bool) -> axum::routing::MethodRouter<Instance> {
    axum::routing::post(
        move |State(instance): State<Instance>,
              axum::extract::Path(name): axum::extract::Path<String>,
              headers: HeaderMap| async move {
            if name.contains('\0') || name.len() > 1024 {
                return Err(error(StatusCode::BAD_REQUEST));
            }
            let profile =
                verification::profile(&instance, headers, &["write", "write:follows", "follow"])
                    .await?;
            if adding {
                crate::abuse::Attempt::new("follow")
                    .local(&instance, &profile.digest)
                    .await?;
            }
            let update = async {
                let mut conn = instance.pool.acquire().await.map_err(|_| ())?;
                crate::database::check_session(&mut conn, &instance.domain)
                    .await
                    .map_err(|_| ())?;
                sqlx::query_scalar::<_, Option<String>>("SELECT fedis.change_tag_follow($1,$2,$3)")
                    .bind(profile.digest.as_slice())
                    .bind(name)
                    .bind(adding)
                    .fetch_one(&mut *conn)
                    .await
                    .map_err(|_| ())
            };
            let name = match tokio::time::timeout(Duration::from_secs(3), update).await {
                Ok(Ok(None)) => return Err(error(StatusCode::FORBIDDEN)),
                Ok(Ok(Some(name))) if name.is_empty() => {
                    return Err(error(StatusCode::UNPROCESSABLE_ENTITY));
                }
                Ok(Ok(Some(name))) => name,
                _ => return Err(error(StatusCode::SERVICE_UNAVAILABLE)),
            };
            Ok((
                [(header::CACHE_CONTROL, "no-store")],
                Json(json!({"name":name,"following":adding})),
            )
                .into_response())
        },
    )
}

async fn decorate_authors(instance: &Instance, posts: &mut [Value]) {
    let mut accounts = vec![];
    for post in posts.iter_mut() {
        accounts.push(post["account"].take());
        if post["reblog"].is_object() {
            accounts.push(post["reblog"]["account"].take());
        }
    }
    crate::profiles::decorate(instance, &mut accounts).await;
    let mut accounts = accounts.into_iter();
    for post in posts.iter_mut() {
        post["account"] = accounts.next().unwrap();
        if post["reblog"].is_object() {
            post["reblog"]["account"] = accounts.next().unwrap();
        }
    }
}

pub(super) async fn public(
    State(instance): State<Instance>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    feed(instance, headers, query, None, None, None).await
}

pub(super) async fn account(
    axum::Extension(service): axum::Extension<Option<std::sync::Arc<crate::incoming::Service>>>,
    State(instance): State<Instance>,
    axum::extract::Path(raw): axum::extract::Path<String>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let target = status_id(&raw).ok_or_else(|| error(StatusCode::NOT_FOUND))?;
    feed(
        instance,
        headers,
        query,
        Some(target),
        None,
        service.as_deref(),
    )
    .await
}

fn origin_filter(query: &str) -> Option<Option<&'static str>> {
    let (mut local, mut remote) = (None, None);
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        let slot = match key.as_ref() {
            "local" => &mut local,
            "remote" => &mut remote,
            _ => continue,
        };
        if slot.is_some() {
            return None;
        }
        *slot = Some(match value.as_ref() {
            "true" | "1" => true,
            "false" | "0" => false,
            _ => return None,
        });
    }
    match (local.unwrap_or_default(), remote.unwrap_or_default()) {
        (true, true) => None,
        (true, false) => Some(Some("local")),
        (false, true) => Some(Some("remote")),
        _ => Some(None),
    }
}

#[derive(Clone, Default)]
pub(crate) struct StatusFilter {
    pub(crate) exclude: bool,
    pub(crate) quotes: bool,
    pub(crate) replies: bool,
    pub(crate) media: bool,
    pinned: bool,
    seen: std::collections::HashSet<i64>,
}

impl StatusFilter {
    fn parse(query: &str, profile: bool) -> Option<Self> {
        let mut reblogs = None;
        let mut quotes = None;
        let (mut replies, mut media, mut pinned) = (None, None, None);
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            let exclude = match key.as_ref() {
                "exclude_reblogs" => &mut reblogs,
                "exclude_quotes" => &mut quotes,
                "exclude_replies" if profile => &mut replies,
                "only_media" if profile => &mut media,
                "pinned" if profile => &mut pinned,
                _ => continue,
            };
            if exclude.is_some() {
                return None;
            }
            *exclude = Some(match value.as_ref() {
                "true" | "1" => true,
                "false" | "0" => false,
                _ => return None,
            });
        }
        Some(Self {
            exclude: reblogs.unwrap_or_default(),
            quotes: quotes.unwrap_or_default(),
            media: media.unwrap_or_default(),
            replies: replies.unwrap_or_default(),
            pinned: pinned.unwrap_or_default(),
            ..Self::default()
        })
    }

    pub(crate) fn batch(
        &mut self,
        rows: &[sqlx::postgres::PgRow],
        authenticated: bool,
    ) -> Result<Vec<(crate::pagination::Cursor, Option<Value>)>, sqlx::Error> {
        let mut items = render_batch(rows, authenticated)?;
        for (_, item) in &mut items {
            if self.media
                && item
                    .as_ref()
                    .is_some_and(|v| v["media_attachments"].as_array().is_none_or(Vec::is_empty))
            {
                *item = None;
            }
            if self.quotes
                && item
                    .as_ref()
                    .is_some_and(|v| !v["quote"].is_null() || !v["reblog"]["quote"].is_null())
            {
                *item = None;
            }
            if let Some(id) = item.as_ref().and_then(|v| v["reblog"]["id"].as_str())
                && (self.exclude || !id.parse().is_ok_and(|id| self.seen.insert(id)))
            {
                *item = None;
            }
        }
        Ok(items)
    }

    /// Posts that a page function chose from its window. It left out boosts of
    /// everything in `seen`.
    fn window(
        &mut self,
        rows: &[sqlx::postgres::PgRow],
        authenticated: bool,
        originals: bool,
    ) -> Result<crate::pagination::Batch<Value>, sqlx::Error> {
        use sqlx::Row;
        let mut items = self.batch(rows, authenticated)?;
        if originals {
            for (row, (cursor, _)) in rows.iter().zip(&mut items) {
                *cursor =
                    crate::pagination::Cursor::ordered(row.try_get("order_id")?, cursor.get())
                        .ok_or(sqlx::Error::RowNotFound)?;
            }
        }
        let more = rows.last().map(|row| row.try_get("more")).transpose()?;
        Ok(crate::pagination::Batch { rows: items, more })
    }

    fn seen(&self) -> Vec<i64> {
        self.seen.iter().copied().collect()
    }
}

async fn feed(
    instance: Instance,
    headers: HeaderMap,
    query: Option<String>,
    target: Option<i64>,
    hashtag: Option<String>,
    service: Option<&crate::incoming::Service>,
) -> Result<Response, Response> {
    use crate::pagination::{Batch, Cursor, Request};
    let digest = if headers.contains_key(header::AUTHORIZATION) {
        Some(
            verification::profile(&instance, headers, &["read", "read:statuses"])
                .await?
                .digest,
        )
    } else {
        None
    };
    let query = query.as_deref().unwrap_or_default();
    let invalid = || error(StatusCode::BAD_REQUEST);
    let request = Request::parse(query).ok_or_else(invalid)?;
    let origin = origin_filter(query).ok_or_else(invalid)?;
    let mut filter = StatusFilter::parse(query, target.is_some()).ok_or_else(invalid)?;
    let exclude_boosts = filter.exclude;
    let exclude_quotes = filter.quotes;
    let media = filter.media;
    let replies = filter.replies;
    let mut reached = None;
    if let (Some(id), Some(service), Some(token)) = (target, service, &digest)
        && !filter.pinned
        && origin != Some("local")
        && let Some(before) = request.history()
    {
        reached = crate::profiles::recent(
            &instance,
            service,
            id,
            token,
            before.map(Cursor::get),
            &filter,
        )
        .await;
    }
    let kind = origin.map(str::to_owned);
    let tag = hashtag.clone();
    let unavailable = || error(StatusCode::SERVICE_UNAVAILABLE);
    let load = async {
        let mut conn = instance.pool.acquire().await.map_err(|_| unavailable())?;
        crate::database::check_session(&mut conn, &instance.domain)
            .await
            .map_err(|_| unavailable())?;
        if let Some(id) = target {
            let visible: bool = sqlx::query_scalar("SELECT fedis.profile_visible($1,$2)")
                .bind(id)
                .bind(digest.as_ref().map(|d| d.as_slice()))
                .fetch_one(&mut *conn)
                .await
                .map_err(|_| unavailable())?;
            if !visible {
                return Err(error(StatusCode::NOT_FOUND));
            }
        }
        request
            .page(async move |scan| {
                // No pins are stored. Never duplicate the regular page as pinned.
                if target.is_some() && filter.pinned {
                    return Ok::<_, sqlx::Error>(Batch::from_iter([]));
                }
                let rows = sqlx::query(
                    "SELECT * FROM fedis.feed_page($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
                )
                .bind(digest.as_ref().map(|d| d.as_slice()))
                .bind(scan.above.map_or(0, Cursor::get))
                .bind(scan.below.map(Cursor::get))
                .bind(scan.ascending)
                .bind(scan.limit as i32)
                .bind(scan.span as i32)
                .bind(filter.seen())
                .bind(target)
                .bind(kind.as_deref())
                .bind(tag.as_deref())
                .bind(filter.replies)
                .bind(filter.media)
                .bind(filter.exclude)
                .bind(filter.quotes)
                .fetch_all(&mut *conn)
                .await?;
                filter.window(&rows, digest.is_some(), false)
            })
            .await
            .map_err(|_| unavailable())
    };
    let mut page = tokio::time::timeout(Duration::from_secs(3), load)
        .await
        .map_err(|_| unavailable())??;
    if let Some(oldest) = reached.and_then(Cursor::new) {
        page.lead_on(oldest);
    }
    if target.is_some() {
        decorate_authors(&instance, &mut page.items).await;
    }
    if let Some(service) = service {
        let fetch = if digest.is_some() {
            remote::Fetch::Links
        } else {
            remote::Fetch::Cached
        };
        remote::enrich(service, &instance, &mut page.items, fetch).await;
    }
    let path = target.map_or_else(
        || "timelines/public".to_owned(),
        |id| format!("accounts/{id}/statuses"),
    );
    let mut endpoint = url::Url::parse(&format!("https://{}/api/v1/{path}", instance.domain))
        .map_err(|_| unavailable())?;
    if let Some(name) = hashtag {
        endpoint
            .path_segments_mut()
            .map_err(|_| unavailable())?
            .pop()
            .push("tag")
            .push(&name);
    }
    if let Some(origin) = origin {
        endpoint.query_pairs_mut().append_pair(origin, "true");
    }
    if exclude_quotes {
        endpoint
            .query_pairs_mut()
            .append_pair("exclude_quotes", "true");
    }
    if exclude_boosts {
        endpoint
            .query_pairs_mut()
            .append_pair("exclude_reblogs", "true");
    }
    for (enabled, key) in [(media, "only_media"), (replies, "exclude_replies")] {
        if enabled {
            endpoint.query_pairs_mut().append_pair(key, "true");
        }
    }
    page_response(page, endpoint, false)
}

pub(super) async fn personal(
    axum::Extension(service): axum::Extension<Option<std::sync::Arc<crate::incoming::Service>>>,
    path: Option<axum::extract::Path<String>>,
    State(instance): State<Instance>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    use crate::pagination::{Cursor, Request};
    let profile = verification::profile(&instance, headers, &["read", "read:statuses"]).await?;
    let list = path
        .map(|axum::extract::Path(raw)| status_id(&raw).ok_or_else(|| error(StatusCode::NOT_FOUND)))
        .transpose()?;
    let mut exclude = None;
    let mut order = None;
    for (key, value) in url::form_urlencoded::parse(query.as_deref().unwrap_or_default().as_bytes())
    {
        if key == "home_order" && list.is_none() {
            if order.is_some() || !matches!(value.as_ref(), "original" | "activity") {
                return Err(error(StatusCode::BAD_REQUEST));
            }
            order = Some(value.into_owned());
        } else if key == "exclude_replies" && list.is_none() {
            if exclude.is_some() {
                return Err(error(StatusCode::BAD_REQUEST));
            }
            exclude = Some(match value.as_ref() {
                "true" | "1" => true,
                "false" | "0" => false,
                _ => return Err(error(StatusCode::BAD_REQUEST)),
            });
        }
    }
    let mut filter = StatusFilter::parse(query.as_deref().unwrap_or_default(), false)
        .ok_or_else(|| error(StatusCode::BAD_REQUEST))?;
    let exclude_boosts = filter.exclude;
    let exclude_quotes = filter.quotes;
    let skip = exclude.unwrap_or(false);
    let mut request = Request::parse(query.as_deref().unwrap_or_default())
        .ok_or_else(|| error(StatusCode::BAD_REQUEST))?;
    let unavailable = || error(StatusCode::SERVICE_UNAVAILABLE);
    let load = async {
        let mut conn = instance.pool.acquire().await.map_err(|_| unavailable())?;
        crate::database::check_session(&mut conn, &instance.domain)
            .await
            .map_err(|_| unavailable())?;
        let (partial, originals): (bool, bool) = if let Some(id) = list {
            let owned: bool = sqlx::query_scalar("SELECT fedis.owns_list($1,$2)")
                .bind(profile.digest.as_slice())
                .bind(id)
                .fetch_one(&mut *conn)
                .await
                .map_err(|_| unavailable())?;
            if !owned {
                return Err(error(StatusCode::NOT_FOUND));
            }
            (false, false)
        } else {
            let (partial, saved) =
                sqlx::query_as("SELECT fedis.rebuild_home($1), fedis.home_originals($1)")
                    .bind(profile.digest.as_slice())
                    .fetch_one(&mut *conn)
                    .await
                    .map_err(|_| unavailable())?;
            (partial, order.as_deref().map_or(saved, |o| o == "original"))
        };
        if originals {
            let bounds: Vec<_> = request.bounds().collect();
            if !bounds.is_empty() {
                let boosts = sqlx::query_as("SELECT * FROM fedis.home_boost_bounds($1,$2)")
                    .bind(profile.digest.as_slice())
                    .bind(bounds)
                    .fetch_all(&mut *conn)
                    .await
                    .map_err(|_| unavailable())?;
                request.order_by_original(&boosts);
            }
        }
        let page = request
            .page(async move |scan| {
                let mut query = sqlx::query(if list.is_some() {
                    "SELECT * FROM fedis.list_page($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)"
                } else if originals {
                    "SELECT * FROM fedis.home_original_page($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)"
                } else {
                    "SELECT * FROM fedis.home_page($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)"
                })
                .bind(profile.digest.as_slice())
                .bind(scan.above.map_or(0, Cursor::get))
                .bind(scan.below.map(Cursor::get))
                .bind(scan.ascending)
                .bind(scan.limit as i32)
                .bind(scan.span as i32)
                .bind(filter.seen())
                .bind(exclude_boosts)
                .bind(exclude_quotes);
                if let Some(id) = list {
                    query = query.bind(id);
                } else {
                    query = query.bind(skip);
                }
                if originals {
                    query = query
                        .bind(scan.above.map_or(0, Cursor::order))
                        .bind(scan.below.map(Cursor::order));
                }
                let rows = query.fetch_all(&mut *conn).await?;
                filter.window(&rows, true, originals)
            })
            .await
            .map_err(|_| unavailable())?;
        Ok::<_, Response>((page, partial, originals))
    };
    let (mut page, partial, originals) = tokio::time::timeout(Duration::from_secs(3), load)
        .await
        .map_err(|_| unavailable())??;
    if let Some(service) = service {
        remote::enrich(&service, &instance, &mut page.items, remote::Fetch::All).await;
    }
    if originals {
        // Android restores home pages by the outer timestamp, while its
        // header displays the original's time. Keep both in the same order.
        for item in &mut page.items {
            if let Some(created) = item["reblog"].get("created_at") {
                item["created_at"] = created.clone();
            }
        }
    }
    let path = list.map_or_else(|| "home".to_owned(), |id| format!("list/{id}"));
    let mut endpoint = url::Url::parse(&format!(
        "https://{}/api/v1/timelines/{path}",
        instance.domain
    ))
    .map_err(|_| unavailable())?;
    if skip {
        endpoint
            .query_pairs_mut()
            .append_pair("exclude_replies", "true");
    }
    if let Some(order) = order {
        endpoint.query_pairs_mut().append_pair("home_order", &order);
    }
    if exclude_quotes {
        endpoint
            .query_pairs_mut()
            .append_pair("exclude_quotes", "true");
    }
    if exclude_boosts {
        endpoint
            .query_pairs_mut()
            .append_pair("exclude_reblogs", "true");
    }
    page_response(page, endpoint, partial)
}

fn render_batch(
    rows: &[sqlx::postgres::PgRow],
    authenticated: bool,
) -> Result<Vec<(crate::pagination::Cursor, Option<Value>)>, sqlx::Error> {
    use crate::pagination::Cursor;
    use sqlx::Row;
    rows.iter()
        .map(|row| {
            let id = Cursor::new(row.try_get("candidate")?).ok_or(sqlx::Error::RowNotFound)?;
            let item = if row.try_get::<Option<i64>, _>("author")?.is_some() {
                render(row, authenticated, false)?
            } else {
                None
            };
            Ok::<_, sqlx::Error>((id, item))
        })
        .collect()
}

fn page_response(
    page: crate::pagination::Page<Value>,
    endpoint: url::Url,
    partial: bool,
) -> Result<Response, Response> {
    let unavailable = || error(StatusCode::SERVICE_UNAVAILABLE);
    let link = page.link(&endpoint);
    let mut response = ([(header::CACHE_CONTROL, "no-store")], Json(page.items)).into_response();
    if partial {
        *response.status_mut() = StatusCode::PARTIAL_CONTENT;
    }
    if let Some(link) = link {
        response
            .headers_mut()
            .insert(header::LINK, link.parse().map_err(|_| unavailable())?);
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_scalars_and_whitespace() {
        let text = "e\u{301}".repeat(MAX_CHARACTERS / 2 - 1);
        assert!(valid_status(&format!("{text} \n")));
        assert!(!valid_status(&format!("{text} \n ")));
        let warning = |n| {
            let body = json!({"status":"x","visibility":"public","spoiler_text":"🦊".repeat(n)});
            parse(
                ComposerLimits::new(false),
                "application/json",
                body.to_string().as_bytes(),
            )
        };
        assert!(warning(500).is_some());
        assert!(warning(501).is_none());
    }

    #[test]
    fn bounded_poll_options() {
        for poll in [
            r#"{"options":["a"],"expires_in":30}"#,
            r#"{"options":["a","b","c","d","e"],"expires_in":30}"#,
            r#"{"options":["a"," a"],"expires_in":30}"#,
            r#"{"options":["a"," "],"expires_in":30}"#,
            r#"{"options":["a","b"],"expires_in":0}"#,
            r#"{"options":["a","b"],"expires_in":2592001}"#,
        ] {
            let input = format!(r#"{{"status":"x","visibility":"public","poll":{poll}}}"#);
            assert!(
                parse(
                    ComposerLimits::new(false),
                    "application/json",
                    input.as_bytes()
                )
                .is_none()
            );
        }
    }

    #[test]
    fn draft_quote_policies() {
        let form = |fields: &str| {
            parse(
                ComposerLimits::new(false),
                "application/x-www-form-urlencoded",
                format!("status=x&{fields}").as_bytes(),
            )
            .map(|p| p.policy)
        };
        for (fields, expected) in [
            ("visibility=private", "manual"),
            ("visibility=private&quote_policy=public", "public"),
            ("visibility=private&quote_approval_policy=public", "nobody"),
            (
                "visibility=direct&recipient_ids[]=2&quote_approval_policy=public",
                "nobody",
            ),
            (
                "visibility=public&quote_approval_policy=nobody&quote_policy=nobody",
                "nobody",
            ),
            ("visibility=unlisted&quote_approval_policy=public", "public"),
        ] {
            assert_eq!(form(fields).as_deref(), Some(expected));
        }
        for fields in [
            "quote_approval_policy=followers",
            "quote_approval_policy=manual",
            "quote_approval_policy=public&quote_policy=nobody",
            "quote_policy=public&quote_approval_policy=nobody",
            "quote_approval_policy=public&quote_approval_policy=public",
            "quote_approval_policy=nobody&scheduled_at=later",
        ] {
            assert!(form(&format!("visibility=public&{fields}")).is_none());
        }
        for value in [
            "null",
            "false",
            r#"{"public":null}"#,
            r#""followers""#,
            r#""unknown""#,
        ] {
            let body = format!(
                r#"{{"status":"x","visibility":"public","quote_approval_policy":{value}}}"#
            );
            assert!(
                parse(
                    ComposerLimits::new(false),
                    "application/json",
                    body.as_bytes()
                )
                .is_none()
            );
        }
    }

    #[test]
    fn only_explicit_plain_text() {
        for body in [
            r#"{"status":"x"}"#,
            r#"{"status":" ","visibility":"public"}"#,
            r#"{"status":"x","visibility":"public","visibility":"private"}"#,
            r#"{"status":"x","visibility":"unlisted","poll":{}}"#,
            r#"{"status":"x","visibility":"private","recipient_ids":["1","1"]}"#,
        ] {
            assert!(
                parse(
                    ComposerLimits::new(false),
                    "application/json",
                    body.as_bytes()
                )
                .is_none()
            );
        }
        let post = parse(ComposerLimits::new(false), "application/x-www-form-urlencoded",
            b"status=+x+&visibility=direct&recipient_ids[]=12&language=en-US&sensitive=true&spoiler_text=warn").unwrap();
        assert_eq!(post.source, " x ");
        assert_eq!(post.recipients, [12]);
        assert_eq!(post.language.as_deref(), Some("en-US"));
        assert!(post.sensitive);
        assert_eq!(post.warning, "warn");
    }
}
