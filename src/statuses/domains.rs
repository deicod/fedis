use super::*;
use crate::{
    domain_policy::normalize,
    pagination::{Cursor, Request},
};
use axum::{
    extract::{Path, RawQuery},
    http::Method,
};

const READ: [&str; 2] = ["admin:read", "admin:read:domain_blocks"];
const WRITE: [&str; 2] = ["admin:write", "admin:write:domain_blocks"];
const ENDPOINT: &str = "/api/v1/admin/domain_blocks";

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    domain: Option<String>,
    severity: Option<String>,
    reject_media: Option<bool>,
    reject_reports: Option<bool>,
    obfuscate: Option<bool>,
    private_comment: Option<String>,
    public_comment: Option<String>,
}

fn parse(headers: &HeaderMap, body: &[u8], creating: bool) -> Option<Rule> {
    let media = headers
        .get(header::CONTENT_TYPE)?
        .to_str()
        .ok()?
        .split(';')
        .next()?
        .trim();
    let mut rule: Rule = if media.eq_ignore_ascii_case("application/json") {
        if body.iter().find(|c| !c.is_ascii_whitespace()) != Some(&b'{') {
            return None;
        }
        serde_json::from_slice(body).ok()?
    } else if media.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        let mut fields = json!({});
        for (k, v) in url::form_urlencoded::parse(body) {
            if fields.get(k.as_ref()).is_some() || v.contains('\u{fffd}') {
                return None;
            }
            fields[k.as_ref()] = match k.as_ref() {
                "reject_media" | "reject_reports" | "obfuscate" => Value::Bool(v.parse().ok()?),
                _ => Value::String(v.into_owned()),
            };
        }
        serde_json::from_value(fields).ok()?
    } else {
        return None;
    };
    if rule.domain.is_some() != creating
        || rule
            .severity
            .as_deref()
            .is_some_and(|s| !matches!(s, "suspend" | "silence" | "noop"))
        || [&rule.private_comment, &rule.public_comment]
            .into_iter()
            .flatten()
            .any(|s| s.contains('\0') || s.chars().count() > 1000)
    {
        return None;
    }
    if creating {
        rule.domain = Some(normalize(rule.domain.as_deref()?).ok()?);
    }
    Some(rule)
}

pub(crate) async fn list(
    State(instance): State<Instance>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let invalid = || error(StatusCode::BAD_REQUEST);
    let query = query.unwrap_or_default();
    let scan = Request::domain_blocks(&query).ok_or_else(invalid)?;
    let mut given = vec![];
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if key == "q" {
            if !given.is_empty() {
                return Err(invalid());
            }
            given.push((
                "q".to_owned(),
                normalize(value.trim()).map_err(|_| invalid())?,
            ));
        }
    }
    if !body.is_empty() || headers.contains_key("x-domain-revision") {
        return Err(error(StatusCode::UNPROCESSABLE_ENTITY));
    }
    let profile = verification::profile(&instance, headers, &READ).await?;
    let found = sqlx::query_as("SELECT * FROM fedis.read_domains($1,NULL,$2,$3,$4,$5,$6)")
        .bind(profile.digest.as_slice())
        .bind(given.first().map(|(_, value)| value.as_str()))
        .bind(scan.above.map_or(0, Cursor::get))
        .bind(scan.below.map(Cursor::get))
        .bind(scan.ascending)
        .bind(scan.limit as i32);
    let Value::Array(page) = reports::run(&instance, found).await? else {
        return Err(error(StatusCode::SERVICE_UNAVAILABLE));
    };
    let link = reports::links(
        &format!("https://{}{ENDPOINT}", instance.domain),
        &given,
        scan.limit,
        page.len() == scan.limit,
        &page,
    );
    let mut response = json_response(Value::Array(page));
    if let Some(link) = link.and_then(|link| link.parse().ok()) {
        response.headers_mut().insert(header::LINK, link);
    }
    Ok(response)
}

pub(crate) async fn preview(
    State(instance): State<Instance>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let invalid = || error(StatusCode::BAD_REQUEST);
    let query = query.unwrap_or_default();
    let mut domain = None;
    let mut count_follows = false;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "domain" if domain.is_none() => {
                domain = Some(normalize(value.trim()).map_err(|_| invalid())?);
            }
            "count_follows" if !count_follows && value == "1" => count_follows = true,
            _ => return Err(invalid()),
        }
    }
    let domain = domain.ok_or_else(invalid)?;
    let profile = verification::profile(&instance, headers, &READ).await?;
    let found = sqlx::query_as("SELECT * FROM fedis.preview_domain($1,$2,$3)")
        .bind(profile.digest.as_slice())
        .bind(domain)
        .bind(count_follows);
    reports::run(&instance, found).await.map(json_response)
}

pub(crate) async fn create(
    State(instance): State<Instance>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(error(StatusCode::BAD_REQUEST));
    }
    change(instance, Method::POST, None, headers, body).await
}

pub(crate) async fn item(
    State(instance): State<Instance>,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let id = status_id(&id).ok_or_else(|| error(StatusCode::NOT_FOUND))?;
    if method != Method::GET {
        return change(instance, method, Some(id), headers, body).await;
    }
    if !body.is_empty() || headers.contains_key("x-domain-revision") {
        return Err(error(StatusCode::UNPROCESSABLE_ENTITY));
    }
    let profile = verification::profile(&instance, headers, &READ).await?;
    let found = sqlx::query_as("SELECT * FROM fedis.read_domains($1,$2,NULL,0,NULL,false,1)")
        .bind(profile.digest.as_slice())
        .bind(id);
    reports::run(&instance, found).await.map(json_response)
}

async fn change(
    instance: Instance,
    method: Method,
    id: Option<i64>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let profile = verification::profile(&instance, headers.clone(), &WRITE).await?;
    let invalid = || error(StatusCode::UNPROCESSABLE_ENTITY);
    let patch = match method {
        Method::POST | Method::PUT => {
            Some(parse(&headers, &body, id.is_none()).ok_or_else(invalid)?)
        }
        _ if body.is_empty() => None,
        _ => return Err(invalid()),
    };
    let mut revisions = headers.get_all("x-domain-revision").iter();
    let expected = match revisions.next() {
        Some(value) if id.is_some() && revisions.next().is_none() => Some(
            value
                .to_str()
                .ok()
                .and_then(status_id)
                .ok_or_else(invalid)?,
        ),
        Some(_) => return Err(invalid()),
        None => None,
    };
    let found = sqlx::query_as("SELECT * FROM fedis.change_domain($1,$2,$3,$4::text::jsonb,$5)")
        .bind(profile.digest.as_slice())
        .bind(id)
        .bind(patch.as_ref().and_then(|r| r.domain.as_deref()))
        .bind(patch.as_ref().map(|r| json!(r).to_string()))
        .bind(expected);
    reports::run(&instance, found).await.map(json_response)
}

fn json_response(body: Value) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}
