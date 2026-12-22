use crate::{Instance, session};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse},
};

pub async fn page() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'",
            ),
        ],
        Html(include_str!("enroll.html")),
    )
}

pub async fn script() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/javascript"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        include_str!("enroll.js"),
    )
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Inspection {
    user: String,
}

pub async fn inspect(
    State(instance): State<Instance>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<impl IntoResponse, StatusCode> {
    let (id, request) = session::json_post::<Inspection>(&headers, &instance.domain, &body)?;
    let person = request
        .user
        .parse::<i64>()
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let event: Option<String> = sqlx::query_scalar("SELECT fedis.inspect_appointment($1,$2)")
        .bind(session::digest(&id))
        .bind(person)
        .fetch_one(&instance.pool)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok((
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_TYPE, "application/json"),
        ],
        event.ok_or(StatusCode::FORBIDDEN)?,
    ))
}
