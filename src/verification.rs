use crate::{Instance, database};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::Duration;

mod update;
pub(super) use update::update;

pub(super) struct Profile {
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
                (Some(_), Some(username), Some(actor_uri), Some(scopes)) => Some(Profile {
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
    let mut account: Value = details
        .and_then(|details| serde_json::from_str(details).ok())
        .ok_or_else(unavailable)?;
    // Use the lock state from the same snapshot as the verified membership.
    let locked = account["locked"].as_bool().ok_or_else(unavailable)?;
    let source = account["source"].as_object_mut().ok_or_else(unavailable)?;
    source.insert(
        "privacy".into(),
        json!(if locked { "private" } else { "public" }),
    );
    source.insert("language".into(), Value::Null);
    source.insert("sensitive".into(), Value::Bool(false));
    Ok(account)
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
            "posting:default:language": source["language"],
            "posting:default:sensitive": source["sensitive"],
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
              headers: HeaderMap| { change_relationship(instance, headers, id, op, query) };
    if op == "pending" {
        axum::routing::get(handler)
    } else {
        axum::routing::post(handler)
    }
}

async fn change_relationship(
    instance: Instance,
    headers: HeaderMap,
    id: String,
    op: &str,
    query: Option<String>,
) -> Result<Response, Response> {
    let cache = [(header::CACHE_CONTROL, "no-store")];
    let error = |status, message: &str| {
        (status, cache.clone(), Json(json!({"error":message}))).into_response()
    };
    let missing = || error(StatusCode::NOT_FOUND, "Record not found");
    let unavailable = || error(StatusCode::SERVICE_UNAVAILABLE, "server_error");
    let scope = if op == "block" {
        "write:blocks"
    } else {
        "write:follows"
    };
    let actor = profile(&instance, headers, &["write", scope, "follow"]).await?;
    if op == "follow" {
        crate::abuse::Attempt::new("follow")
            .local(&instance, &actor.digest)
            .await?;
    }
    let peer = id.parse::<i64>().map_err(|_| missing())?;
    let mut expected = None;
    for (name, value) in
        url::form_urlencoded::parse(query.as_deref().unwrap_or_default().as_bytes())
    {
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
    let change = async {
        let mut conn = instance.pool.acquire().await.map_err(|_| unavailable())?;
        database::check_session(&mut conn, &instance.domain)
            .await
            .map_err(|_| unavailable())?;
        sqlx::query_as::<
            _,
            (
                Option<bool>,
                Option<bool>,
                bool,
                bool,
                Option<i64>,
                Option<i64>,
            ),
        >("SELECT * FROM fedis.local_relationship($1,$2,$3,$4)")
        .bind(actor.digest.as_slice())
        .bind(peer)
        .bind(op)
        .bind(expected)
        .fetch_optional(&mut *conn)
        .await
        .map_err(|e| {
            if e.as_database_error().and_then(|e| e.code()).as_deref() == Some("42501") {
                error(StatusCode::FORBIDDEN, "This action is not allowed")
            } else {
                unavailable()
            }
        })
    };
    let (outgoing, incoming, blocking, blocked_by, outgoing_id, incoming_id) =
        tokio::time::timeout(Duration::from_secs(3), change)
            .await
            .map_err(|_| unavailable())??
            .ok_or_else(missing)?;
    Ok((
        cache,
        Json(json!({
            "id": peer.to_string(), "following": outgoing == Some(true),
            "requested": outgoing == Some(false), "showing_reblogs": outgoing.is_some(),
            "followed_by": incoming == Some(true), "requested_by": incoming == Some(false),
            "notifying":false,"languages":null,"blocking":blocking,"blocked_by":blocked_by,
            "request_id":outgoing_id.filter(|_| outgoing == Some(false)).map(|n| n.to_string()),
            "requested_by_id":incoming_id.filter(|_| incoming == Some(false)).map(|n| n.to_string()),
            "muting":false,"muting_notifications":false,"muting_expires_at":null,
            "domain_blocking":false,"endorsed":false,"note":""
        })),
    )
        .into_response())
}
