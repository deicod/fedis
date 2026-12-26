use crate::{Instance, database};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::Duration;

mod update;
pub(super) use update::{clear, limits, update};

pub(super) struct Profile {
    pub(super) id: i64,
    pub(super) digest: [u8; 32],
    username: String,
    actor_uri: String,
    details: Option<String>,
    pub(super) scopes: Vec<String>,
}

struct Identity {
    profile: Option<Profile>,
    id: i64,
    name: String,
    website: Option<String>,
}

pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let (scheme, value) = values.next()?.to_str().ok()?.split_once(' ')?;
    let value = value.trim_start_matches(' ');
    (values.next().is_none()
        && scheme.eq_ignore_ascii_case("Bearer")
        && value.len() == 64
        && value.bytes().all(|c| c.is_ascii_hexdigit()))
    .then_some(value)
}

async fn authenticate(
    instance: &Instance,
    headers: HeaderMap,
    with_account: bool,
) -> Result<Identity, Response> {
    let unauthorized = || {
        (
            StatusCode::UNAUTHORIZED,
            [
                (header::WWW_AUTHENTICATE, "Bearer"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            Json(json!({"error":"invalid_token"})),
        )
            .into_response()
    };
    let digest: [u8; 32] = Sha256::digest(bearer(&headers).ok_or_else(unauthorized)?).into();
    let lookup = async {
        let mut conn = instance.pool.acquire().await.map_err(|_| ())?;
        database::check_session(&mut conn, &instance.domain)
            .await
            .map_err(|_| ())?;
        let query = if with_account {
            "SELECT id, name, website, account_id, username, actor_uri, scopes, details FROM fedis.verify_account($1)"
        } else {
            "SELECT id, name, website, account_id, username, actor_uri, scopes, NULL::text FROM fedis.verify_token($1)"
        };
        sqlx::query_as(query)
            .bind(digest.as_slice())
            .fetch_optional(&mut *conn)
            .await
            .map_err(|_| ())
    };
    match tokio::time::timeout(Duration::from_secs(3), lookup).await {
        Ok(Ok(Some((id, name, website, account, username, actor_uri, scopes, details)))) => {
            let account: Option<i64> = account;
            let profile = match (account, username, actor_uri, scopes) {
                (Some(id), Some(username), Some(actor_uri), Some(scopes)) => Some(Profile {
                    id,
                    digest,
                    username,
                    actor_uri,
                    details,
                    scopes,
                }),
                (None, None, None, None) => None,
                _ => return Err(unauthorized()),
            };
            Ok(Identity {
                id,
                name,
                website,
                profile,
            })
        }
        Ok(Ok(None)) => Err(unauthorized()),
        _ => Err((
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CACHE_CONTROL, "no-store")],
            Json(json!({"error":"server_error"})),
        )
            .into_response()),
    }
}

pub(super) async fn app(
    State(instance): State<Instance>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let app = authenticate(&instance, headers, false).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"id":app.id.to_string(),"name":app.name,"website":app.website})),
    )
        .into_response())
}

pub(super) async fn profile(
    instance: &Instance,
    headers: HeaderMap,
    accepted: &[&str],
) -> Result<Profile, Response> {
    checked_profile(authenticate(instance, headers, false).await?, accepted)
}

fn require_user(identity: Identity) -> Result<Profile, Response> {
    let Some(profile) = identity.profile else {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            [(header::CACHE_CONTROL, "no-store")],
            Json(json!({"error":"This action requires an authenticated user"})),
        )
            .into_response());
    };
    Ok(profile)
}

fn checked_profile(identity: Identity, accepted: &[&str]) -> Result<Profile, Response> {
    let profile = require_user(identity)?;
    if !profile
        .scopes
        .iter()
        .any(|s| accepted.contains(&s.as_str()))
    {
        return Err((
            StatusCode::FORBIDDEN,
            [
                (header::CACHE_CONTROL, "no-store"),
                (
                    header::WWW_AUTHENTICATE,
                    r#"Bearer error="insufficient_scope""#,
                ),
            ],
            Json(json!({"error":"insufficient_scope"})),
        )
            .into_response());
    }
    Ok(profile)
}

async fn credential_account(
    instance: &Instance,
    headers: HeaderMap,
    accepted: &[&str],
) -> Result<Value, Response> {
    let identity = authenticate(instance, headers, true).await?;
    let profile = checked_profile(identity, accepted)?;
    credential_details(profile.details.as_deref())
}

fn unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"error":"server_error"})),
    )
        .into_response()
}

fn credential_details(details: Option<&str>) -> Result<Value, Response> {
    details
        .and_then(|details| serde_json::from_str(details).ok())
        .ok_or_else(unavailable)
}

pub(super) async fn account(
    State(instance): State<Instance>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let account =
        credential_account(&instance, headers, &["profile", "read", "read:accounts"]).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(account)).into_response())
}

// Neither collection has a storage or write path. Notification policy
// does not create content filters.
pub(super) async fn announcements(
    State(instance): State<Instance>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    require_user(authenticate(&instance, headers, false).await?)?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(json!([]))).into_response())
}

pub(super) async fn filters(
    State(instance): State<Instance>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    profile(&instance, headers, &["read", "read:filters"]).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(json!([]))).into_response())
}

pub(super) async fn preferences(
    State(instance): State<Instance>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let account = credential_account(&instance, headers, &["read", "read:accounts"]).await?;
    let source = &account["source"];
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "posting:default:visibility": source["privacy"],
            "posting:default:quote_policy": source["quote_policy"],
            "posting:default:language": source["language"],
            "posting:default:sensitive": source["sensitive"],
            "reading:home:order": source["home_order"],
            "reading:expand:media": "default",
            "reading:expand:spoilers": false
        })),
    )
        .into_response())
}

pub(super) async fn userinfo(
    State(instance): State<Instance>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let p = profile(&instance, headers, &["profile"]).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"sub":p.actor_uri,"iss":format!("https://{}/",instance.domain),
            "preferred_username":p.username,"profile":format!("https://{}/@{}",instance.domain,p.username)})),
    ).into_response())
}

pub(super) fn relationship(op: &'static str) -> axum::routing::MethodRouter<Instance> {
    let handler =
        move |State(instance): State<Instance>,
              Path(id): Path<String>,
              axum::extract::RawQuery(query): axum::extract::RawQuery,
              headers: HeaderMap,
              body: Bytes| { change_relationship(instance, headers, id, op, query, body) };
    if op == "pending" {
        axum::routing::get(handler)
    } else {
        axum::routing::post(handler)
    }
}

/// One option of a command, or nothing if the request leaves it out.
/// Everything else in the request is ignored, as Fedis does not support it.
fn option(headers: &HeaderMap, query: &str, body: &[u8], name: &str) -> Result<Option<String>, ()> {
    #[derive(Default, serde::Deserialize)]
    #[serde(default)]
    struct Options {
        notify: Value,
        notifications: Value,
        duration: Value,
    }
    let media = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .unwrap_or_default()
        .trim();
    let mut found = Vec::new();
    let mut form = query.as_bytes().to_vec();
    if media.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        form.push(b'&');
        form.extend_from_slice(body);
    } else if media.eq_ignore_ascii_case("application/json") && !body.is_empty() {
        let options = serde_json::from_slice::<Options>(body).map_err(|_| ())?;
        let value = match name {
            "duration" => options.duration,
            "notifications" => options.notifications,
            _ => options.notify,
        };
        match value {
            Value::Null => (),
            Value::String(value) => found.push(value),
            Value::Bool(value) if name != "duration" => found.push(value.to_string()),
            Value::Number(value) if name == "duration" => found.push(value.to_string()),
            _ => return Err(()),
        }
    }
    found.extend(
        url::form_urlencoded::parse(&form)
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned()),
    );
    if found.len() > 1 {
        return Err(());
    }
    Ok(found.pop())
}

fn flag(value: Option<String>) -> Result<Option<bool>, ()> {
    match value.as_deref() {
        None => Ok(None),
        Some("true" | "1") => Ok(Some(true)),
        Some("false" | "0") => Ok(Some(false)),
        Some(_) => Err(()),
    }
}

async fn change_relationship(
    instance: Instance,
    headers: HeaderMap,
    id: String,
    op: &str,
    query: Option<String>,
    body: Bytes,
) -> Result<Response, Response> {
    let cache = [(header::CACHE_CONTROL, "no-store")];
    let error = |status, message: &str| {
        (status, cache.clone(), Json(json!({"error":message}))).into_response()
    };
    let missing = || error(StatusCode::NOT_FOUND, "Record not found");
    let unavailable = || error(StatusCode::SERVICE_UNAVAILABLE, "server_error");
    let scope = match op {
        "block" | "unblock" => "write:blocks",
        "mute" | "unmute" => "write:mutes",
        _ => "write:follows",
    };
    let query = query.unwrap_or_default();
    let read = |name| option(&headers, &query, &body, name);
    let choice = match op {
        "follow" => read("notify").and_then(flag),
        "mute" => read("notifications").and_then(flag),
        _ => Ok(None),
    };
    // Seconds. Zero is a mute without an end, just as leaving it out.
    let duration = match op {
        "mute" => read("duration")
            .and_then(|value| value.map(|v| v.parse::<u32>().map_err(|_| ())).transpose()),
        _ => Ok(None),
    };
    let actor = profile(&instance, headers, &["write", scope, "follow"]).await?;
    let choice = choice.map_err(|_| {
        let name = if op == "mute" {
            "notifications"
        } else {
            "notify"
        };
        error(StatusCode::BAD_REQUEST, &format!("Invalid {name}"))
    })?;
    let duration = duration.map_err(|_| error(StatusCode::BAD_REQUEST, "Invalid duration"))?;
    if op == "follow" {
        crate::abuse::Attempt::new("follow")
            .local(&instance, &actor.digest)
            .await?;
    }
    let peer = id.parse::<i64>().map_err(|_| missing())?;
    let mut expected = None;
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if name == "request_id" {
            if expected.is_some() {
                return Err(error(StatusCode::BAD_REQUEST, "Duplicate request_id"));
            }
            expected = Some(
                value
                    .parse::<i64>()
                    .map_err(|_| error(StatusCode::BAD_REQUEST, "Invalid request_id"))?,
            );
        }
    }
    let failed = |error: Option<&sqlx::Error>| {
        database::report(&format!("relationship command {op}"), error);
        unavailable()
    };
    let change = async {
        let mut conn = instance
            .pool
            .acquire()
            .await
            .map_err(|e| failed(Some(&e)))?;
        database::check_session(&mut conn, &instance.domain)
            .await
            .map_err(|_| unavailable())?;
        let command = if matches!(op, "mute" | "unmute") {
            sqlx::query_scalar::<_, Option<String>>("SELECT fedis.mute_person($1,$2,$3,$4,$5)")
                .bind(actor.digest.as_slice())
                .bind(peer)
                .bind(op == "mute")
                .bind(choice)
                .bind(duration.map(i64::from))
        } else {
            sqlx::query_scalar("SELECT fedis.local_relationship($1,$2,$3,$4,$5)")
                .bind(actor.digest.as_slice())
                .bind(peer)
                .bind(op)
                .bind(expected)
                .bind(choice)
        };
        command.fetch_one(&mut *conn).await.map_err(|e| {
            if e.as_database_error().and_then(|e| e.code()).as_deref() == Some("42501") {
                error(StatusCode::FORBIDDEN, "This action is not allowed")
            } else {
                failed(Some(&e))
            }
        })
    };
    let relationship = tokio::time::timeout(Duration::from_secs(3), change)
        .await
        .map_err(|_| failed(None))??
        .ok_or_else(missing)?;
    let relationship: Value = serde_json::from_str(&relationship).map_err(|_| unavailable())?;
    Ok((cache, Json(relationship)).into_response())
}
