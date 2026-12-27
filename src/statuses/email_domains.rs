use super::{error, media_type, reports, status_id};
use crate::{Instance, domain_policy::normalize, pagination, verification};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};

const READ: [&str; 2] = ["admin:read", "admin:read:email_domain_blocks"];
const WRITE: [&str; 2] = ["admin:write", "admin:write:email_domain_blocks"];
pub(crate) const ENDPOINT: &str = "/api/v1/admin/email_domain_blocks";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Block {
    domain: String,
    #[serde(default)]
    allow_with_approval: bool,
}

fn block_domain(headers: &HeaderMap, body: &[u8]) -> Option<String> {
    let media = media_type(headers)?;
    let block: Block = if media.eq_ignore_ascii_case("application/json") {
        if body.iter().find(|c| !c.is_ascii_whitespace()) != Some(&b'{') {
            return None;
        }
        serde_json::from_slice(body).ok()?
    } else if media.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        let mut fields = json!({});
        for (key, value) in url::form_urlencoded::parse(body) {
            if fields.get(key.as_ref()).is_some() {
                return None;
            }
            fields[key.as_ref()] = match key.as_ref() {
                "domain" => Value::String(value.into_owned()),
                "allow_with_approval" if matches!(value.as_ref(), "false" | "0") => {
                    Value::Bool(false)
                }
                _ => return None,
            };
        }
        serde_json::from_value(fields).ok()?
    } else {
        return None;
    };
    let name = block.domain.trim();
    if block.allow_with_approval
        || name.contains('%')
        || name.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    normalize(name).ok()
}

pub(crate) async fn list(
    State(instance): State<Instance>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let profile = verification::profile(&instance, headers, &READ).await?;
    let scan = pagination::Request::staff(query.as_deref().unwrap_or_default())
        .ok_or_else(|| error(StatusCode::BAD_REQUEST))?
        .closest();
    let result =
        sqlx::query_as("SELECT * FROM fedis.read_email_domain_blocks($1,NULL,$2,$3,$4,$5)")
            .bind(profile.digest)
            .bind(scan.above.map_or(0, pagination::Cursor::get))
            .bind(scan.below.map(pagination::Cursor::get))
            .bind(scan.ascending)
            .bind(scan.limit as i32);
    let Value::Array(page) = reports::run(&instance, result).await? else {
        return Err(error(StatusCode::SERVICE_UNAVAILABLE));
    };
    let link = reports::links(
        &format!("https://{}{ENDPOINT}", instance.domain),
        &[],
        scan.limit,
        page.len() == scan.limit,
        &page,
    );
    let mut response = fresh(Value::Array(page));
    if let Some(link) = link.and_then(|link| link.parse().ok()) {
        response.headers_mut().insert(header::LINK, link);
    }
    Ok(response)
}

pub(crate) async fn create(
    State(instance): State<Instance>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let profile = verification::profile(&instance, headers.clone(), &WRITE).await?;
    let domain =
        block_domain(&headers, &body).ok_or_else(|| error(StatusCode::UNPROCESSABLE_ENTITY))?;
    let result = sqlx::query_as("SELECT * FROM fedis.change_email_domain_block($1,NULL,$2)")
        .bind(profile.digest)
        .bind(domain);
    reports::run(&instance, result).await.map(fresh)
}

pub(crate) async fn item(
    State(instance): State<Instance>,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let read = method == Method::GET;
    let scopes = if read { &READ } else { &WRITE };
    let profile = verification::profile(&instance, headers, scopes).await?;
    let id = status_id(&id).ok_or_else(|| error(StatusCode::NOT_FOUND))?;
    if !body.is_empty() {
        return Err(error(StatusCode::UNPROCESSABLE_ENTITY));
    }
    let statement = if read {
        "SELECT * FROM fedis.read_email_domain_blocks($1,$2,0,NULL,false,1)"
    } else {
        "SELECT * FROM fedis.change_email_domain_block($1,$2,NULL)"
    };
    reports::run(
        &instance,
        sqlx::query_as(statement).bind(profile.digest).bind(id),
    )
    .await
    .map(fresh)
}

fn fresh(body: Value) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}
