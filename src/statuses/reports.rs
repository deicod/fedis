use super::*;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Report {
    account_id: String,
    status_ids: Vec<String>,
    collection_ids: Vec<String>,
    rule_ids: Vec<String>,
    category: Option<String>,
    comment: String,
    forward: bool,
    #[serde(deserialize_with = "domains")]
    forward_to_domains: Option<Vec<String>>,
}

// Missing selects the origin. An explicit empty list selects nobody.
// Reject null so a malformed choice never widens disclosure.
fn domains<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<Vec<String>>, D::Error> {
    let mut names = Vec::<String>::deserialize(input)?;
    if names.len() > 32 {
        return Err(serde::de::Error::custom("too many domains"));
    }
    for name in &mut names {
        let Ok(url::Host::Domain(host)) = url::Host::parse(name) else {
            return Err(serde::de::Error::custom("invalid domain"));
        };
        let host = host.strip_suffix('.').unwrap_or(&host);
        if !crate::config::canonical_host(host) {
            return Err(serde::de::Error::custom("invalid domain"));
        }
        *name = host.to_owned();
    }
    names.sort_unstable();
    names.dedup();
    Ok(Some(names))
}

/// What staff can correct about a case
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Correction {
    #[serde(deserialize_with = "given")]
    category: Option<String>,
    #[serde(deserialize_with = "given")]
    rule_ids: Option<Vec<String>>,
}

/// A missing field stays as it is. `null` is no value for either of them.
fn given<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    input: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(input).map(Some)
}

fn parse<T: serde::de::DeserializeOwned>(media: &str, body: &[u8]) -> Option<T> {
    if media.eq_ignore_ascii_case("application/json") {
        return (body.iter().find(|c| !c.is_ascii_whitespace()) == Some(&b'{'))
            .then(|| serde_json::from_slice(body).ok())?;
    }
    if !media.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        return None;
    }
    let mut fields = json!({});
    for (key, value) in url::form_urlencoded::parse(body) {
        if value.contains('\u{fffd}') || fields.get(key.as_ref()).is_some() {
            return None;
        }
        let value = value.into_owned();
        match key.as_ref() {
            "status_ids[]" | "collection_ids[]" | "rule_ids[]" | "forward_to_domains[]" => {
                let name = key.strip_suffix("[]")?;
                if fields[name].is_null() {
                    fields[name] = json!([]);
                }
                fields[name].as_array_mut()?.push(Value::String(value));
            }
            "forward" => fields["forward"] = Value::Bool(value.parse().ok()?),
            "account_id" | "comment" | "category" => fields[key.as_ref()] = Value::String(value),
            _ => return None,
        }
    }
    serde_json::from_value(fields).ok()
}

fn ids(values: &[String]) -> Option<Vec<i64>> {
    if values.len() > 20 {
        return None;
    }
    values.iter().map(|s| status_id(s)).collect()
}

pub(crate) async fn create(
    State(instance): State<Instance>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let input = parse::<Report>(media_type(&headers).unwrap_or_default(), &body);
    let profile = verification::profile(&instance, headers, &["write", "write:reports"]).await?;
    let invalid = || error(StatusCode::UNPROCESSABLE_ENTITY);
    let input = input.ok_or_else(invalid)?;
    let target = status_id(&input.account_id).ok_or_else(invalid)?;
    let statuses = ids(&input.status_ids).ok_or_else(invalid)?;
    let rules = ids(&input.rule_ids).ok_or_else(invalid)?;
    if input.comment.contains('\0') || input.comment.chars().count() > 1000 {
        return Err(invalid());
    }
    if !input.collection_ids.is_empty() {
        return Err(error(StatusCode::NOT_FOUND));
    }
    let unavailable = || error(StatusCode::SERVICE_UNAVAILABLE);
    crate::abuse::Attempt::new("report")
        .local(&instance, &profile.digest)
        .await?;
    let submit = async {
        let mut tx = instance.pool.begin().await.map_err(|_| unavailable())?;
        crate::database::check_session(&mut tx, &instance.domain)
            .await
            .map_err(|_| unavailable())?;
        let (code, payload): (i32, Option<String>) =
            sqlx::query_as("SELECT * FROM fedis.submit_report($1,$2,$3,$4,$5,$6,$7,$8)")
                .bind(profile.digest.as_slice())
                .bind(target)
                .bind(statuses)
                .bind(input.comment)
                .bind(input.category.as_deref().unwrap_or("other"))
                .bind(rules)
                .bind(input.forward)
                .bind(input.forward_to_domains)
                .fetch_one(&mut *tx)
                .await
                .map_err(|_| unavailable())?;
        match code {
            200 => {
                let report: Value = serde_json::from_str(&payload.ok_or_else(unavailable)?)
                    .map_err(|_| unavailable())?;
                tx.commit().await.map_err(|_| unavailable())?;
                Ok(([(header::CACHE_CONTROL, "no-store")], Json(report)).into_response())
            }
            403 => Err(error(StatusCode::FORBIDDEN)),
            404 => Err(error(StatusCode::NOT_FOUND)),
            422 => Err(invalid()),
            _ => Err(unavailable()),
        }
    };
    tokio::time::timeout(Duration::from_secs(3), submit)
        .await
        .map_err(|_| unavailable())?
}

use crate::pagination::{Cursor, Request};
use axum::{
    Extension,
    extract::{Path, RawQuery},
};
use std::collections::BTreeMap;

type Service = Extension<Option<std::sync::Arc<crate::incoming::Service>>>;

const READ: [&str; 2] = ["admin:read", "admin:read:reports"];
const WRITE: [&str; 2] = ["admin:write", "admin:write:reports"];
const FILTERS: [&str; 4] = ["resolved", "unresolved", "account_id", "target_account_id"];

/// Which cases a page shows. The reference reads the same words as true or false
/// and finds nothing for an account ID that is no number.
struct Filter {
    closed: Option<bool>,
    source: Option<i64>,
    target: Option<i64>,
    /// As sent, for the links
    given: Vec<(String, String)>,
}

pub(super) fn means_yes(value: &str) -> bool {
    !matches!(
        value,
        "" | "0" | "f" | "F" | "false" | "FALSE" | "off" | "OFF"
    )
}

impl Filter {
    fn read(query: &str) -> Option<Self> {
        let mut given = BTreeMap::new();
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            if FILTERS.contains(&key.as_ref())
                && given.insert(key.into_owned(), value.into_owned()).is_some()
            {
                return None;
            }
        }
        let on = |name| {
            given
                .get(name)
                .is_some_and(|value: &String| means_yes(value))
        };
        let account = |name| {
            given
                .get(name)
                .map(|value: &String| value.parse().unwrap_or(0))
        };
        Some(Self {
            closed: match (on("resolved"), on("unresolved")) {
                (true, true) => None,
                (closed, _) => Some(closed),
            },
            source: account("account_id"),
            target: account("target_account_id"),
            given: given.into_iter().collect(),
        })
    }
}

/// Finish the public posts of all cases like those of a timeline for visitors.
async fn finish(instance: &Instance, service: &Service, cases: &mut [Value]) {
    let mut posts = vec![];
    let mut counts = vec![];
    for case in cases.iter_mut() {
        let before = posts.len();
        if let Some(shown) = case.get_mut("statuses").and_then(Value::as_array_mut) {
            posts.append(shown);
        }
        counts.push(posts.len() - before);
    }
    posts.iter_mut().for_each(crate::tracking::filter);
    if let Some(service) = service.0.as_deref() {
        remote::enrich(service, instance, &mut posts, remote::Fetch::Cached).await;
    }
    let mut posts = posts.into_iter();
    for (case, count) in cases.iter_mut().zip(counts) {
        if let Some(shown) = case.get_mut("statuses").and_then(Value::as_array_mut) {
            shown.extend(posts.by_ref().take(count));
        }
    }
}

pub(crate) async fn list(
    service: Service,
    State(instance): State<Instance>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let query = query.unwrap_or_default();
    let invalid = || error(StatusCode::BAD_REQUEST);
    let scan = Request::staff(&query).ok_or_else(invalid)?.single();
    let filter = Filter::read(&query).ok_or_else(invalid)?;
    let profile = verification::profile(&instance, headers, &READ).await?;
    let found = sqlx::query_as("SELECT * FROM fedis.list_reports($1,$2,$3,$4,$5,$6,$7,$8)")
        .bind(profile.digest.to_vec())
        .bind(filter.closed)
        .bind(filter.source)
        .bind(filter.target)
        .bind(scan.above.map_or(0, Cursor::get))
        .bind(scan.below.map(Cursor::get))
        .bind(scan.ascending)
        .bind(scan.limit as i32);
    let mut page = run(&instance, found).await?;
    let Value::Array(mut cases) = page["reports"].take() else {
        return Err(error(StatusCode::SERVICE_UNAVAILABLE));
    };
    finish(&instance, &service, &mut cases).await;
    let link = links(
        &format!("https://{}/api/v1/admin/reports", instance.domain),
        &filter.given,
        scan.limit,
        page["more"] == true,
        &cases,
    );
    let mut response = ([(header::CACHE_CONTROL, "no-store")], Json(cases)).into_response();
    if let Some(link) = link.and_then(|link| link.parse().ok()) {
        response.headers_mut().insert(header::LINK, link);
    }
    Ok(response)
}

/// Like the reference, lead on only from a page that was full. Every page with
/// an entry leads back to newer ones.
pub(super) fn links(
    endpoint: &str,
    given: &[(String, String)],
    limit: usize,
    more: bool,
    page: &[Value],
) -> Option<String> {
    page_links(
        endpoint,
        given,
        limit,
        page.last().filter(|_| more),
        page.first(),
    )
}

pub(super) fn page_links(
    endpoint: &str,
    given: &[(String, String)],
    limit: usize,
    oldest: Option<&Value>,
    newest: Option<&Value>,
) -> Option<String> {
    let mut endpoint = url::Url::parse(endpoint).ok()?;
    endpoint.query_pairs_mut().extend_pairs(given);
    let target = |rel: &str, key: &str, entry: &Value| {
        let mut url = endpoint.clone();
        url.query_pairs_mut()
            .append_pair("limit", &limit.to_string())
            .append_pair(key, entry["id"].as_str()?);
        Some(format!(r#"<{url}>; rel="{rel}""#))
    };
    let older = oldest.and_then(|entry| target("next", "max_id", entry));
    let newer = newest.and_then(|entry| target("prev", "min_id", entry));
    match (older, newer) {
        (Some(older), Some(newer)) => Some(format!("{older}, {newer}")),
        (older, newer) => older.or(newer),
    }
}

pub(crate) async fn show(
    service: Service,
    State(instance): State<Instance>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    review(service, instance, headers, &id, Step::Read).await
}

pub(crate) async fn evidence(
    State(instance): State<Instance>,
    Path((id, post)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let post = status_id(&post).ok_or_else(|| error(StatusCode::NOT_FOUND))?;
    review(Extension(None), instance, headers, &id, Step::Look(post)).await
}

pub(crate) async fn update(
    service: Service,
    State(instance): State<Instance>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let input = parse(media_type(&headers).unwrap_or_default(), &body);
    review(service, instance, headers, &id, Step::Correct(input)).await
}

pub(crate) async fn change(
    service: Service,
    State(instance): State<Instance>,
    Path((id, command)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let command = ["assign_to_self", "unassign", "resolve", "reopen"]
        .into_iter()
        .find(|known| *known == command)
        .ok_or_else(|| error(StatusCode::NOT_FOUND))?;
    review(service, instance, headers, &id, Step::Move(command)).await
}

/// The state of a case that somebody has read before changing it
pub(super) fn expected(headers: &HeaderMap) -> Result<Option<i64>, Response> {
    let mut revisions = headers.get_all("x-report-revision").iter();
    let Some(value) = revisions.next() else {
        return Ok(None);
    };
    let revision = value.to_str().ok().and_then(status_id);
    revision
        .filter(|_| revisions.next().is_none())
        .map(Some)
        .ok_or_else(|| error(StatusCode::BAD_REQUEST))
}

/// What staff do with one case
enum Step {
    Read,
    /// Inspect the saved evidence of one post.
    Look(i64),
    Move(&'static str),
    /// Correct category and rules, unless the body was invalid.
    Correct(Option<Correction>),
}

async fn review(
    service: Service,
    instance: Instance,
    headers: HeaderMap,
    id: &str,
    step: Step,
) -> Result<Response, Response> {
    let id = status_id(id).ok_or_else(|| error(StatusCode::NOT_FOUND))?;
    let expected = expected(&headers)?;
    let scopes = if matches!(step, Step::Read | Step::Look(_)) {
        &READ
    } else {
        &WRITE
    };
    let profile = verification::profile(&instance, headers, scopes).await?;
    let (mut post, mut category, mut rules) = (None, None, None);
    let command = match step {
        Step::Read => "read_report",
        Step::Look(id) => {
            post = Some(id);
            "read_evidence"
        }
        Step::Move(command) => command,
        Step::Correct(input) => {
            let invalid = || error(StatusCode::UNPROCESSABLE_ENTITY);
            let input = input.ok_or_else(invalid)?;
            category = input.category;
            if category
                .as_deref()
                .is_some_and(|name| !matches!(name, "other" | "spam" | "legal" | "violation"))
            {
                return Err(invalid());
            }
            rules = match input.rule_ids {
                // A form cannot send an empty list, only an empty entry.
                Some(named) if named == [""] => Some(vec![]),
                Some(named) => Some(ids(&named).ok_or_else(invalid)?),
                None => None,
            };
            "update_report"
        }
    };
    let change = sqlx::query_as("SELECT * FROM fedis.review_report($1,$2,$3,$4,$5,$6,$7)")
        .bind(profile.digest.to_vec())
        .bind(id)
        .bind(command)
        .bind(expected)
        .bind(post)
        .bind(category)
        .bind(rules);
    let mut case = run(&instance, change).await?;
    // Like every other ID. JavaScript would round the number and ask for another post.
    if let Some(original) = case.pointer_mut("/evidence/boost_of_id")
        && let Some(id) = original.as_i64()
    {
        *original = id.to_string().into();
    }
    finish(&instance, &service, std::slice::from_mut(&mut case)).await;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(case)).into_response())
}

type Outcome = (i32, Option<String>);

/// Run one of the staff functions in a transaction of its own. Nothing leaves
/// before its audit event is safe.
pub(super) async fn run(
    instance: &Instance,
    query: sqlx::query::QueryAs<'_, sqlx::Postgres, Outcome, sqlx::postgres::PgArguments>,
) -> Result<Value, Response> {
    let unavailable = || error(StatusCode::SERVICE_UNAVAILABLE);
    let operation = async {
        let mut tx = instance.pool.begin().await.map_err(|_| unavailable())?;
        crate::database::check_session(&mut tx, &instance.domain)
            .await
            .map_err(|_| unavailable())?;
        let (code, payload) = query.fetch_one(&mut *tx).await.map_err(|_| unavailable())?;
        match code {
            200 => {
                let body = serde_json::from_str(&payload.ok_or_else(unavailable)?)
                    .map_err(|_| unavailable())?;
                tx.commit().await.map_err(|_| unavailable())?;
                Ok(body)
            }
            403 => Err(error(StatusCode::FORBIDDEN)),
            404 => Err(error(StatusCode::NOT_FOUND)),
            409 => Err(error(StatusCode::CONFLICT)),
            422 => Err(error(StatusCode::UNPROCESSABLE_ENTITY)),
            _ => Err(unavailable()),
        }
    };
    tokio::time::timeout(Duration::from_secs(3), operation)
        .await
        .map_err(|_| unavailable())?
}
