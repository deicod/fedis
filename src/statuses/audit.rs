use super::{error, reports, status_id};
use crate::{
    Instance,
    pagination::{Cursor, Request},
    verification,
};
use axum::{
    Json,
    extract::{RawQuery, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Datelike, NaiveDate, SecondsFormat, Utc};
use serde_json::Value;

pub(crate) const ENDPOINT: &str = "/api/v1/admin/action_logs";
const READ: [&str; 2] = ["admin:read", "admin:read:audit"];

#[derive(Default)]
struct Filter {
    subject: Option<i64>,
    actor: Option<i64>,
    action: Option<String>,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
    since: i64,
    given: Vec<(String, String)>,
}

fn time(value: &str) -> Option<DateTime<Utc>> {
    let stamp = if value.len() == 10 {
        let day = NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()?;
        if day.format("%Y-%m-%d").to_string() != value {
            return None;
        }
        day.and_hms_opt(0, 0, 0)?.and_utc()
    } else {
        if !(20..=32).contains(&value.len()) {
            return None;
        }
        DateTime::parse_from_rfc3339(value).ok()?.to_utc()
    };
    let nanos = stamp.timestamp_subsec_nanos();
    ((1..=9999).contains(&stamp.year()) && nanos < 1_000_000_000 && nanos.is_multiple_of(1000))
        .then_some(stamp)
}

impl Filter {
    /// Once the shared pagination parser has validated the cursor fields.
    fn read(query: &str) -> Option<Self> {
        let mut filter = Self::default();
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            if filter.given.iter().any(|(given, _)| given == &key) {
                return None;
            }
            match key.as_ref() {
                "target_user_id" => filter.subject = Some(status_id(&value)?),
                "actor_user_id" => filter.actor = Some(status_id(&value)?),
                "from" => filter.from = Some(time(&value)?),
                "to" => filter.to = Some(time(&value)?),
                "action" => {
                    if value.is_empty()
                        || value.len() > 40
                        || !value.bytes().all(|c| c.is_ascii_lowercase() || c == b'_')
                    {
                        return None;
                    }
                    filter.action = Some(value.to_string());
                }
                "since_id" => filter.since = value.parse().ok()?,
                _ => continue,
            }
            filter.given.push((key.into_owned(), value.into_owned()));
        }
        if matches!((filter.from, filter.to), (Some(from), Some(to)) if from >= to) {
            return None;
        }
        Some(filter)
    }
}

pub(crate) async fn list(
    State(instance): State<Instance>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let profile = verification::profile(&instance, headers, &READ).await?;
    let query = query.unwrap_or_default();
    let invalid = || error(StatusCode::BAD_REQUEST);
    let scan = Request::staff(&query).ok_or_else(invalid)?.single();
    let filter = Filter::read(&query).ok_or_else(invalid)?;
    let stamp = |date: DateTime<Utc>| date.to_rfc3339_opts(SecondsFormat::Micros, true);
    let result = sqlx::query_as(
        "SELECT * FROM fedis.list_audit($1,$2,$3,$4,$5::text::timestamptz,$6::text::timestamptz,$7,$8,$9,$10,$11)",
    )
    .bind(profile.digest)
    .bind(filter.subject)
    .bind(filter.actor)
    .bind(filter.action)
    .bind(filter.from.map(stamp))
    .bind(filter.to.map(stamp))
    .bind(filter.since)
    .bind(scan.above.map_or(0, Cursor::get))
    .bind(scan.below.map(Cursor::get))
    .bind(scan.ascending)
    .bind(scan.limit as i32);
    let mut page = reports::run(&instance, result).await?;
    let Value::Array(events) = page["events"].take() else {
        return Err(error(StatusCode::SERVICE_UNAVAILABLE));
    };
    let link = reports::page_links(
        &format!("https://{}{ENDPOINT}", instance.domain),
        &filter.given,
        scan.limit,
        events.last().filter(|_| page["older"] == true),
        events.first().filter(|_| page["newer"] == true),
    );
    let mut response = ([(header::CACHE_CONTROL, "no-store")], Json(events)).into_response();
    if let Some(link) = link.and_then(|link| link.parse().ok()) {
        response.headers_mut().insert(header::LINK, link);
    }
    Ok(response)
}
