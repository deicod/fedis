use super::*;
use axum::{
    extract::{Path, RawQuery},
    http::Method,
};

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
        || (creating && rule.severity.is_none())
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
        rule.domain = Some(crate::domain_policy::normalize(rule.domain.as_deref()?).ok()?);
    }
    Some(rule)
}

pub(crate) async fn collection(
    State(instance): State<Instance>,
    method: Method,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let mut before = None;
    for (name, value) in url::form_urlencoded::parse(query.as_deref().unwrap_or("").as_bytes()) {
        if name != "max_id" || before.is_some() || method != Method::GET {
            return Err(error(StatusCode::BAD_REQUEST));
        }
        before = Some(status_id(&value).ok_or_else(|| error(StatusCode::BAD_REQUEST))?);
    }
    request(instance, method, None, before, headers, body).await
}

pub(crate) async fn item(
    State(instance): State<Instance>,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let id = status_id(&id).ok_or_else(|| error(StatusCode::NOT_FOUND))?;
    request(instance, method, Some(id), None, headers, body).await
}

async fn request(
    instance: Instance,
    method: Method,
    id: Option<i64>,
    before: Option<i64>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let read = method == Method::GET;
    let scopes = if read {
        ["admin:read", "admin:read:domain_blocks"]
    } else {
        ["admin:write", "admin:write:domain_blocks"]
    };
    let profile = verification::profile(&instance, headers.clone(), &scopes).await?;
    let invalid = || error(StatusCode::UNPROCESSABLE_ENTITY);
    let unavailable = || error(StatusCode::SERVICE_UNAVAILABLE);
    let patch = match method {
        Method::POST | Method::PUT => {
            Some(parse(&headers, &body, id.is_none()).ok_or_else(invalid)?)
        }
        _ if body.is_empty() => None,
        _ => return Err(invalid()),
    };
    let mut revisions = headers.get_all("x-domain-revision").iter();
    let expected = match revisions.next() {
        Some(value) if !read && id.is_some() && revisions.next().is_none() => Some(
            value
                .to_str()
                .ok()
                .and_then(status_id)
                .ok_or_else(invalid)?,
        ),
        Some(_) => return Err(invalid()),
        None => None,
    };
    let operation = async {
        let mut tx = instance.pool.begin().await.map_err(|_| unavailable())?;
        crate::database::check_session(&mut tx, &instance.domain)
            .await
            .map_err(|_| unavailable())?;
        let (code, payload): (i32, Option<String>) = if read {
            sqlx::query_as("SELECT 200,fedis.read_domains($1,$2,$3)")
                .bind(profile.digest.as_slice())
                .bind(id)
                .bind(before)
                .fetch_one(&mut *tx)
                .await
        } else {
            sqlx::query_as("SELECT * FROM fedis.change_domain($1,$2,$3,$4::text::jsonb,$5)")
                .bind(profile.digest.as_slice())
                .bind(id)
                .bind(patch.as_ref().and_then(|r| r.domain.as_deref()))
                .bind(patch.as_ref().map(|r| json!(r).to_string()))
                .bind(expected)
                .fetch_one(&mut *tx)
                .await
        }
        .map_err(|_| unavailable())?;
        if code == 409 {
            return Err(error(StatusCode::CONFLICT));
        }
        let payload = payload.ok_or_else(|| error(StatusCode::NOT_FOUND))?;
        tx.commit().await.map_err(|_| unavailable())?;
        Ok((
            [
                (header::CACHE_CONTROL, "no-store"),
                (header::CONTENT_TYPE, "application/json"),
            ],
            payload,
        )
            .into_response())
    };
    tokio::time::timeout(Duration::from_secs(3), operation)
        .await
        .map_err(|_| unavailable())?
}
