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
use sqlx::{Connection, PgPool};
use std::collections::BTreeMap;

mod requests;

pub(super) fn routes() -> Router<Instance> {
    Router::new()
        .route("/api/v1/notifications", get(list))
        .route("/api/v1/notifications/unread_count", get(count))
        .route("/api/v1/notifications/{id}", get(show))
        .route("/api/v1/notifications/{id}/dismiss", post(dismiss))
        .route("/api/v1/notifications/clear", post(clear))
        .route("/api/v1/markers", get(marker).post(mark))
        .route("/api/v2/notifications", get(groups))
        .route("/api/v2/notifications/unread_count", get(group_count))
        .route("/api/v2/notifications/{key}", get(group_show))
        .route("/api/v2/notifications/{key}/accounts", get(group_accounts))
        .route("/api/v2/notifications/{key}/dismiss", post(group_dismiss))
        .route("/api/v2/notifications/clear", post(clear))
        .route("/api/v1/notifications/requests", get(requests::list))
        .route(
            "/api/v1/notifications/requests/merged",
            get(requests::merged),
        )
        .route(
            "/api/v1/notifications/requests/accept",
            post(requests::accept_all),
        )
        .route(
            "/api/v1/notifications/requests/dismiss",
            post(requests::dismiss_all),
        )
        .route("/api/v1/notifications/requests/{id}", get(requests::show))
        .route(
            "/api/v1/notifications/requests/{id}/accept",
            post(requests::accept),
        )
        .route(
            "/api/v1/notifications/requests/{id}/dismiss",
            post(requests::dismiss),
        )
        .route(
            "/api/v1/notifications/policy",
            get(requests::flags)
                .put(requests::set_flags)
                .patch(requests::set_flags),
        )
        .route(
            "/api/v2/notifications/policy",
            get(requests::policy)
                .put(requests::set_policy)
                .patch(requests::set_policy),
        )
        .layer(DefaultBodyLimit::max(8192))
}

/// Remove a batch of alerts that have reached their age and the private
/// copies of posts that can no longer come back.
pub(super) async fn expire(pool: &PgPool, domain: &str) -> Result<(), sqlx::Error> {
    let mut conn = pool.acquire().await?;
    database::check_session(&mut conn, domain)
        .await
        .map_err(|e| sqlx::Error::Protocol(e.into()))?;
    sqlx::query("SELECT fedis.expire_alerts()")
        .execute(&mut *conn)
        .await?;
    sqlx::query("SELECT fedis.expire_removed_posts()")
        .execute(&mut *conn)
        .await?;
    Ok(())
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
            "account_id" => {
                // Reports use the same negative server IDs as the moderation queue.
                let id = match value.strip_prefix('-') {
                    Some(server) => -decimal(server)?,
                    None => decimal(&value)?,
                };
                opts[name] = json!(id);
            }
            "max_id" | "min_id" | "since_id" => opts[name] = json!(decimal(&value)?),
            "include_filtered" => opts[name] = json!(matches!(value.as_ref(), "true" | "1")),
            "expand_accounts" => opts[name] = json!(value),
            "types" | "exclude_types" | "grouped_types" | "supported_types" => {
                if opts[name].is_null() {
                    opts[name] = json!([])
                }
                opts[name].as_array_mut().ok_or(BAD)?.push(json!(value));
            }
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
    if !matches!(
        op,
        "mark"
            | "clear"
            | "dismiss"
            | "group_dismiss"
            | "request:accept"
            | "request:dismiss"
            | "request:set_policy"
            | "request:set_flags"
    ) {
        // Pages and counts that include staff alerts commit an inspection with
        // the same snapshot used for membership and grant checks.
        let snapshot = if op == "marker" || op.starts_with("request:") {
            "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY"
        } else {
            "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ"
        };
        sqlx::query(snapshot)
            .execute(&mut *tx)
            .await
            .map_err(|_| BUSY)?;
    }
    sqlx::query("SET LOCAL statement_timeout='2s'")
        .execute(&mut *tx)
        .await
        .map_err(|_| BUSY)?;
    let request = op.strip_prefix("request:");
    let query = if op.starts_with("group") {
        "SELECT * FROM fedis.grouped_notifications($1,$2,$3::text::jsonb)"
    } else if request.is_some() {
        "SELECT * FROM fedis.alert_requests($1,$2,$3::text::jsonb)"
    } else {
        "SELECT * FROM fedis.individual_notifications($1,$2,$3::text::jsonb)"
    };
    let (code, payload): (i32, Option<String>) = sqlx::query_as(query)
        .bind(key.as_slice())
        .bind(request.unwrap_or(op))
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
    let mut value: Value = serde_json::from_str(&payload.ok_or(BUSY)?).map_err(|_| BUSY)?;
    let mut links = HeaderMap::new();
    let (path, first, last) = match op {
        "groups" => (
            "v2/notifications".to_owned(),
            value["first"].as_str(),
            value["last"].as_str(),
        ),
        "group_accounts" => (
            format!(
                "v2/notifications/{}/accounts",
                opts["key"].as_str().ok_or(BUSY)?
            ),
            value["first"].as_str(),
            value["last"].as_str(),
        ),
        "list" | "request:list" => {
            let rows = value.as_array().ok_or(BUSY)?;
            (
                match request {
                    Some(_) => "v1/notifications/requests",
                    None => "v1/notifications",
                }
                .to_owned(),
                rows.first().and_then(|row| row["id"].as_str()),
                rows.last().and_then(|row| row["id"].as_str()),
            )
        }
        _ => (String::new(), None, None),
    };
    if let (Some(first), Some(last)) = (first, last) {
        let link = |cursor: &str, id: &str, rel: &str| {
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
                if matches!(
                    key.trim_end_matches("[]"),
                    "limit"
                        | "account_id"
                        | "types"
                        | "exclude_types"
                        | "include_filtered"
                        | "grouped_types"
                        | "expand_accounts"
                        | "supported_types"
                ) {
                    query.append_pair(&key, &value);
                }
            }
            query.append_pair(cursor, id);
            format!(
                "<https://{}/api/{path}?{}>; rel=\"{rel}\"",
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
    if matches!(op, "groups" | "group_show" | "group_accounts") {
        value = value["body"].take();
    }
    if let Some(known) = opts["supported_types"].as_array() {
        explain(&mut value, known, &instance.domain, crate::web::offered());
    }
    crate::tracking::filter(&mut value);
    Ok((cache, links, Json(value)).into_response())
}

/// Explain non-baseline types to apps that explicitly list the types they know.
fn explain(value: &mut Value, known: &[Value], domain: &str, offered: bool) {
    let accounts: BTreeMap<_, _> = ["accounts", "partial_accounts"]
        .into_iter()
        .flat_map(|key| value[key].as_array().into_iter().flatten())
        .filter_map(|account| Some((account["id"].as_str()?.to_owned(), mention(account)?)))
        .collect();
    let value = if value.get("notification_groups").is_some() {
        &mut value["notification_groups"]
    } else {
        value
    };
    let alerts = match value {
        Value::Array(alerts) => alerts.as_mut_slice(),
        one => std::slice::from_mut(one),
    };
    for alert in alerts {
        let kind = &alert["type"];
        if known.contains(kind) {
            continue;
        }
        let first = || {
            alert["sample_account_ids"][0]
                .as_str()
                .and_then(|id| accounts.get(id).cloned())
                .or_else(|| mention(&alert["account"]))
        };
        let (title, link) = match kind.as_str() {
            Some("moderation_warning") => (
                "You have received a moderation warning.".to_owned(),
                alert["moderation_warning"]["id"]
                    .as_str()
                    .map(|id| (format!("/disputes/strikes/{id}"), "Read the decision")),
            ),
            Some("admin.report") => {
                let report = &alert["report"];
                let Some(id) = report["id"].as_str() else {
                    continue;
                };
                let title = match (first(), mention(&report["target_account"])) {
                    (Some(server), Some(target)) => format!("{server} reported {target}"),
                    _ => "A new report needs review.".to_owned(),
                };
                (
                    title,
                    Some((format!("/admin/reports/{id}"), "Open the case")),
                )
            }
            Some("admin.sign_up") => {
                let count = alert["notifications_count"].as_u64().unwrap_or(1);
                let title = match (first(), count) {
                    (Some(name), 1) => format!("{name} signed up"),
                    (Some(name), 2) => format!("{name} and one other signed up"),
                    (Some(name), n) if n > 2 => format!("{name} and {} others signed up", n - 1),
                    _ => "Someone signed up.".to_owned(),
                };
                (
                    title,
                    Some(("/admin/accounts".to_owned(), "Open the people queue")),
                )
            }
            _ => continue,
        };
        let summary = match link {
            Some((path, label)) if offered => {
                format!(r#"This app can't show it. <a href="https://{domain}{path}">{label}</a>."#)
            }
            _ => "This app can't show it.".to_owned(),
        };
        alert["fallback"] = json!({
            "title": title,
            "summary": summary,
            "description": null,
        });
    }
}

fn mention(account: &Value) -> Option<String> {
    let acct = crate::authorize::escape(account["acct"].as_str()?);
    Some(if account["id"].as_str()?.starts_with('-') {
        crate::authorize::escape(account["username"].as_str()?)
    } else {
        format!("@{acct}")
    })
}

async fn page(instance: Instance, headers: HeaderMap, raw: Option<String>, op: &str) -> Response {
    let raw = raw.unwrap_or_default();
    let opts = match options(&raw, matches!(op, "count" | "group_count")) {
        Ok(v) => v,
        Err(s) => return error(s),
    };
    if op == "groups"
        && let Some(mode) = opts["expand_accounts"].as_str()
        && !matches!(mode, "full" | "partial_avatars")
    {
        return error(BAD);
    }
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
/// All that somebody can say about a single entry: the types that the app knows
fn known(raw: &str, mut opts: Value) -> Result<Value, Status> {
    if raw.len() > 8192 {
        return Err(BAD);
    }
    let types: Vec<_> = url::form_urlencoded::parse(raw.as_bytes())
        .filter_map(|(key, value)| {
            matches!(key.as_ref(), "supported_types" | "supported_types[]").then_some(value)
        })
        .collect();
    if !types.is_empty() {
        opts["supported_types"] = json!(types);
    }
    Ok(opts)
}
async fn item(
    i: Instance,
    h: HeaderMap,
    id: String,
    raw: Option<String>,
    op: &str,
) -> Result<Response, Response> {
    let id = decimal(&id).map_err(|_| error(Status::NOT_FOUND))?;
    let opts = known(raw.as_deref().unwrap_or_default(), json!({"id":id})).map_err(error)?;
    execute(&i, &h, op, opts, "").await.map_err(error)
}
async fn show(
    State(i): State<Instance>,
    h: HeaderMap,
    Path(id): Path<String>,
    RawQuery(q): RawQuery,
) -> Result<Response, Response> {
    item(i, h, id, q, "show").await
}
async fn dismiss(
    State(i): State<Instance>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, Response> {
    item(i, h, id, None, "dismiss").await
}

async fn groups(State(i): State<Instance>, h: HeaderMap, RawQuery(q): RawQuery) -> Response {
    page(i, h, q, "groups").await
}
async fn group_count(State(i): State<Instance>, h: HeaderMap, RawQuery(q): RawQuery) -> Response {
    page(i, h, q, "group_count").await
}
async fn group(i: Instance, h: HeaderMap, key: String, q: Option<String>, op: &str) -> Response {
    if key.len() > 96
        || !key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_'))
    {
        return error(Status::NOT_FOUND);
    }
    let raw = q.unwrap_or_default();
    // Only the people of a group come in pages.
    let opts = match op {
        "group_accounts" => options(&raw, false),
        _ => known(&raw, json!({"limit":40})),
    };
    let Ok(mut opts) = opts else {
        return error(BAD);
    };
    opts["key"] = json!(key);
    execute(&i, &h, op, opts, &raw).await.unwrap_or_else(error)
}
async fn group_show(
    State(i): State<Instance>,
    h: HeaderMap,
    Path(key): Path<String>,
    RawQuery(q): RawQuery,
) -> Response {
    group(i, h, key, q, "group_show").await
}
async fn group_dismiss(
    State(i): State<Instance>,
    h: HeaderMap,
    Path(key): Path<String>,
) -> Response {
    group(i, h, key, None, "group_dismiss").await
}
async fn group_accounts(
    State(i): State<Instance>,
    h: HeaderMap,
    Path(key): Path<String>,
    RawQuery(q): RawQuery,
) -> Response {
    group(i, h, key, q, "group_accounts").await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signup_fallback_counts_the_whole_group() {
        let account = json!({"id":"1", "acct":"newcomer"});
        let known = [json!("mention")];
        let mut group = json!({
            "accounts":[account],
            "notification_groups":[{
                "type":"admin.sign_up", "notifications_count":12,
                "sample_account_ids":["1","2","3","4","5","6","7","8"]
            }]
        });
        explain(&mut group, &known, "one.test", true);
        assert_eq!(
            group["notification_groups"][0]["fallback"]["title"],
            "@newcomer and 11 others signed up"
        );

        let mut item = json!({"type":"admin.sign_up", "account":account});
        explain(&mut item, &known, "one.test", true);
        assert_eq!(item["fallback"]["title"], "@newcomer signed up");
    }
}
