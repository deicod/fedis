use crate::{Instance, database, statuses::error, verification::bearer};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, RawQuery, State},
    http::{HeaderMap, StatusCode as Status, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::Connection;

pub(super) fn routes() -> Router<Instance> {
    Router::new()
        .route("/api/v1/notifications", get(list))
        .route("/api/v1/notifications/unread_count", get(count))
        .route("/api/v1/notifications/{id}", get(show))
        .route("/api/v1/notifications/{id}/dismiss", post(dismiss))
        .route("/api/v1/notifications/clear", post(clear))
        .route("/api/v1/markers", get(marker).post(mark))
        .layer(DefaultBodyLimit::max(8192))
}

const BAD: Status = Status::BAD_REQUEST;
const BUSY: Status = Status::SERVICE_UNAVAILABLE;

fn decimal(s: &str) -> Result<i64, Status> {
    if !s.bytes().all(|c| c.is_ascii_digit()) {
        return Err(BAD);
    }
    s.parse().map_err(|_| BAD)
}

fn options(raw: &str, count: bool) -> Result<Value, Status> {
    if raw.len() > 8192 {
        return Err(BAD);
    }
    let mut opts = json!({"limit":if count{100}else{40}});
    for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        let name = key.strip_suffix("[]").unwrap_or(&key);
        match name {
            "limit" => opts[name] = json!(decimal(&value)?.clamp(1, if count { 1000 } else { 40 })),
            "account_id" | "max_id" | "min_id" | "since_id" => opts[name] = json!(decimal(&value)?),
            "include_filtered" => opts[name] = json!(matches!(value.as_ref(), "true" | "1")),
            "types" | "exclude_types" => {
                if opts[name].is_null() {
                    opts[name] = json!([])
                }
                opts[name].as_array_mut().ok_or(BAD)?.push(json!(value));
            }
            // All currently produced types are baseline in Mastodon v5.0.4.
            "supported_types" => (),
            "timeline" if value == "notifications" => opts["notifications"] = json!(true),
            _ => (),
        }
    }
    Ok(opts)
}

fn marker_input(headers: &HeaderMap, body: &[u8]) -> Result<Value, Status> {
    let mut opts = json!({});
    let content = headers
        .get(header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.split(';').next());
    match content {
        Some("application/json") => {
            let value: Value = serde_json::from_slice(body).map_err(|_| BAD)?;
            for (field, key) in [("last_read_id", "id"), ("version", "version")] {
                if let Some(v) = value["notifications"].get(field) {
                    opts[key] = json!(decimal(
                        &v.as_str()
                            .map(String::from)
                            .unwrap_or_else(|| v.to_string())
                    )?);
                }
            }
        }
        Some("application/x-www-form-urlencoded") => {
            for (key, v) in url::form_urlencoded::parse(body) {
                match key.as_ref() {
                    "notifications[last_read_id]" => opts["id"] = json!(decimal(&v)?),
                    "notifications[version]" => opts["version"] = json!(decimal(&v)?),
                    _ => (),
                }
            }
        }
        _ => return Err(Status::UNSUPPORTED_MEDIA_TYPE),
    }
    if opts["id"].is_null() {
        return Err(BAD);
    }
    Ok(opts)
}

async fn execute(
    instance: &Instance,
    headers: &HeaderMap,
    op: &str,
    opts: Value,
    raw: &str,
) -> Result<Response, Status> {
    let key = Sha256::digest(bearer(headers).ok_or(Status::UNAUTHORIZED)?.as_bytes());
    let mut conn = instance.pool.acquire().await.map_err(|_| BUSY)?;
    database::check_session(&mut conn, &instance.domain)
        .await
        .map_err(|_| BUSY)?;
    let mut tx = conn.begin().await.map_err(|_| BUSY)?;
    // Keep token verification, membership permissions and serialization on one
    // snapshot. Writes instead take the recipient lock before reading state.
    if matches!(op, "marker" | "list" | "count" | "show") {
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await
            .map_err(|_| BUSY)?;
    }
    sqlx::query("SET LOCAL statement_timeout='2s'")
        .execute(&mut *tx)
        .await
        .map_err(|_| BUSY)?;
    let (code, payload): (i32, Option<String>) =
        sqlx::query_as("SELECT * FROM fedis.individual_notifications($1,$2,$3::text::jsonb)")
            .bind(key.as_slice())
            .bind(op)
            .bind(opts.to_string())
            .fetch_one(&mut *tx)
            .await
            .map_err(|_| BUSY)?;
    tx.commit().await.map_err(|_| BUSY)?;
    let cache = [(header::CACHE_CONTROL, "no-store")];
    if code == 409 {
        return Ok((
            Status::CONFLICT,
            cache,
            Json(json!({"error":"Conflict during update, please try again"})),
        )
            .into_response());
    }
    if code != 200 {
        return Err(Status::from_u16(code as u16).unwrap_or(BUSY));
    }
    let value: Value = serde_json::from_str(&payload.ok_or(BUSY)?).map_err(|_| BUSY)?;
    let mut links = HeaderMap::new();
    if let Some(rows) = value.as_array()
        && let (Some(first), Some(last)) = (rows.first(), rows.last())
    {
        let link = |cursor: &str, row: &Value, rel: &str| {
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
                if matches!(
                    key.trim_end_matches("[]"),
                    "limit"
                        | "account_id"
                        | "types"
                        | "exclude_types"
                        | "include_filtered"
                        | "supported_types"
                ) {
                    query.append_pair(&key, &value);
                }
            }
            query.append_pair(cursor, row["id"].as_str().unwrap_or_default());
            format!(
                "<https://{}/api/v1/notifications?{}>; rel=\"{rel}\"",
                instance.domain,
                query.finish()
            )
        };
        links.insert(
            header::LINK,
            format!(
                "{}, {}",
                link("max_id", last, "next"),
                link("min_id", first, "prev")
            )
            .parse()
            .map_err(|_| BUSY)?,
        );
    }
    Ok((cache, links, Json(value)).into_response())
}

async fn page(instance: Instance, headers: HeaderMap, raw: Option<String>, op: &str) -> Response {
    let raw = raw.unwrap_or_default();
    let opts = match options(&raw, op == "count") {
        Ok(v) => v,
        Err(s) => return error(s),
    };
    execute(&instance, &headers, op, opts, &raw)
        .await
        .unwrap_or_else(error)
}

async fn list(State(i): State<Instance>, h: HeaderMap, RawQuery(q): RawQuery) -> Response {
    page(i, h, q, "list").await
}
async fn count(State(i): State<Instance>, h: HeaderMap, RawQuery(q): RawQuery) -> Response {
    page(i, h, q, "count").await
}
async fn marker(State(i): State<Instance>, h: HeaderMap, RawQuery(q): RawQuery) -> Response {
    page(i, h, q, "marker").await
}
async fn mark(State(i): State<Instance>, h: HeaderMap, body: Bytes) -> Response {
    let opts = match marker_input(&h, &body) {
        Ok(v) => v,
        Err(s) => return error(s),
    };
    execute(&i, &h, "mark", opts, "")
        .await
        .unwrap_or_else(error)
}
async fn clear(State(i): State<Instance>, h: HeaderMap) -> Response {
    execute(&i, &h, "clear", json!({}), "")
        .await
        .unwrap_or_else(error)
}
async fn item(i: Instance, h: HeaderMap, id: String, op: &str) -> Response {
    let Ok(id) = decimal(&id) else {
        return error(Status::NOT_FOUND);
    };
    execute(&i, &h, op, json!({"id":id}), "")
        .await
        .unwrap_or_else(error)
}
async fn show(State(i): State<Instance>, h: HeaderMap, Path(id): Path<String>) -> Response {
    item(i, h, id, "show").await
}
async fn dismiss(State(i): State<Instance>, h: HeaderMap, Path(id): Path<String>) -> Response {
    item(i, h, id, "dismiss").await
}
