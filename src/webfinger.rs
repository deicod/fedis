use crate::{Instance, database};
use axum::{
    Json,
    extract::{RawQuery, State},
    http::{StatusCode, header},
    response::IntoResponse,
};
use serde_json::json;
use std::time::Duration;

pub(super) async fn lookup(
    State(instance): State<Instance>,
    RawQuery(query): RawQuery,
) -> Result<impl IntoResponse, StatusCode> {
    let query = query.ok_or(StatusCode::BAD_REQUEST)?;
    let mut resources = url::form_urlencoded::parse(query.as_bytes())
        .filter_map(|(key, value)| (key == "resource").then_some(value));
    let subject = resources.next().ok_or(StatusCode::BAD_REQUEST)?;
    if resources.next().is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let (handle, domain) = subject
        .strip_prefix("acct:")
        .and_then(|value| value.split_once('@'))
        .ok_or(StatusCode::NOT_FOUND)?;
    if domain != instance.domain
        || !(1..=30).contains(&handle.len())
        || !handle
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
    {
        return Err(StatusCode::NOT_FOUND);
    }

    let lookup = async {
        let mut conn = instance.pool.acquire().await.map_err(|_| ())?;
        database::check_session(&mut conn, &instance.domain)
            .await
            .map_err(|_| ())?;
        sqlx::query_scalar::<_, Option<String>>("SELECT fedis.webfinger($1)")
            .bind(handle)
            .fetch_one(&mut *conn)
            .await
            .map_err(|_| ())
    };
    let actor = match tokio::time::timeout(Duration::from_secs(3), lookup).await {
        Ok(Ok(Some(actor))) => actor,
        Ok(Ok(None)) => return Err(StatusCode::NOT_FOUND),
        _ => return Err(StatusCode::SERVICE_UNAVAILABLE),
    };
    Ok((
        [
            (header::CONTENT_TYPE, "application/jrd+json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Json(json!({"subject": subject, "links": [
            {"rel":"self","type":"application/activity+json","href":actor}
        ]})),
    ))
}
