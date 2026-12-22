use crate::{Instance, database};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::time::Duration;

struct Profile {
    id: i64,
    username: String,
    actor_uri: String,
    scopes: Vec<String>,
}

struct Identity {
    profile: Option<Profile>,
    id: i64,
    name: String,
    website: Option<String>,
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let (scheme, value) = values.next()?.to_str().ok()?.split_once(' ')?;
    let value = value.trim_start_matches(' ');
    (values.next().is_none()
        && scheme.eq_ignore_ascii_case("Bearer")
        && value.len() == 64
        && value.bytes().all(|c| c.is_ascii_hexdigit()))
    .then_some(value)
}

async fn authenticate(instance: &Instance, headers: HeaderMap) -> Result<Identity, Response> {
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
    let token = bearer(&headers).ok_or_else(unauthorized)?;
    let lookup = async {
        let mut conn = instance.pool.acquire().await.map_err(|_| ())?;
        database::check_session(&mut conn, &instance.domain)
            .await
            .map_err(|_| ())?;
        sqlx::query_as("SELECT id, name, website, account_id, username, actor_uri, scopes FROM fedis.verify_token($1)")
            .bind(Sha256::digest(token.as_bytes()).as_slice())
            .fetch_optional(&mut *conn)
            .await
            .map_err(|_| ())
    };
    match tokio::time::timeout(Duration::from_secs(3), lookup).await {
        Ok(Ok(Some((id, name, website, account, username, actor_uri, scopes)))) => {
            let profile = match (account, username, actor_uri, scopes) {
                (Some(id), Some(username), Some(actor_uri), Some(scopes)) => Some(Profile {
                    id,
                    username,
                    actor_uri,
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
    let app = authenticate(&instance, headers).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"id":app.id.to_string(),"name":app.name,"website":app.website})),
    )
        .into_response())
}

async fn profile(
    instance: &Instance,
    headers: HeaderMap,
    accepted: &[&str],
) -> Result<Profile, Response> {
    let identity = authenticate(instance, headers).await?;
    let Some(profile) = identity.profile else {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            [(header::CACHE_CONTROL, "no-store")],
            Json(json!({"error":"This action requires an authenticated user"})),
        )
            .into_response());
    };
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

pub(super) async fn account(
    State(instance): State<Instance>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let p = profile(&instance, headers, &["profile", "read", "read:accounts"]).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(
            json!({"id":p.id.to_string(),"username":p.username,"acct":p.username,
            "uri":p.actor_uri,"url":format!("https://{}/@{}", instance.domain,p.username)}),
        ),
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
