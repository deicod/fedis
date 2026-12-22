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

struct App {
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

async fn authenticate(instance: Instance, headers: HeaderMap) -> Result<App, Response> {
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
        sqlx::query_as("SELECT id, name, website FROM fedis.verify_app_token($1)")
            .bind(Sha256::digest(token.as_bytes()).as_slice())
            .fetch_optional(&mut *conn)
            .await
            .map_err(|_| ())
    };
    match tokio::time::timeout(Duration::from_secs(3), lookup).await {
        Ok(Ok(Some((id, name, website)))) => Ok(App { id, name, website }),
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
    let app = authenticate(instance, headers).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"id":app.id.to_string(),"name":app.name,"website":app.website})),
    )
        .into_response())
}

pub(super) async fn account(
    State(instance): State<Instance>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    authenticate(instance, headers).await?;
    Ok((
        StatusCode::UNPROCESSABLE_ENTITY,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"error":"This action requires an authenticated user"})),
    )
        .into_response())
}
