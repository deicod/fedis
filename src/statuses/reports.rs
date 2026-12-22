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

fn parse_report(media: &str, body: &[u8]) -> Option<Report> {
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
    let media = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .unwrap_or_default()
        .trim();
    let input = parse_report(media, &body);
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

use axum::extract::Path;

pub(crate) async fn show(
    State(instance): State<Instance>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    review(instance, headers, &id, "read_report", None).await
}

pub(crate) async fn evidence(
    State(instance): State<Instance>,
    Path((id, post)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let post = status_id(&post).ok_or_else(|| error(StatusCode::NOT_FOUND))?;
    review(instance, headers, &id, "read_evidence", Some(post)).await
}

pub(crate) async fn change(
    State(instance): State<Instance>,
    Path((id, command)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    if !matches!(
        command.as_str(),
        "assign_to_self" | "unassign" | "resolve" | "reopen"
    ) {
        return Err(error(StatusCode::NOT_FOUND));
    }
    review(instance, headers, &id, &command, None).await
}

async fn review(
    instance: Instance,
    headers: HeaderMap,
    id: &str,
    command: &str,
    post: Option<i64>,
) -> Result<Response, Response> {
    let id = status_id(id).ok_or_else(|| error(StatusCode::NOT_FOUND))?;
    let mut revisions = headers.get_all("x-report-revision").iter();
    let expected = match revisions.next() {
        Some(value) => Some(
            value
                .to_str()
                .ok()
                .and_then(status_id)
                .filter(|_| revisions.next().is_none())
                .ok_or_else(|| error(StatusCode::BAD_REQUEST))?,
        ),
        None => None,
    };
    let scopes = if matches!(command, "read_report" | "read_evidence") {
        ["admin:read", "admin:read:reports"]
    } else {
        ["admin:write", "admin:write:reports"]
    };
    let profile = verification::profile(&instance, headers, &scopes).await?;
    let unavailable = || error(StatusCode::SERVICE_UNAVAILABLE);
    let operation = async {
        let mut tx = instance.pool.begin().await.map_err(|_| unavailable())?;
        crate::database::check_session(&mut tx, &instance.domain)
            .await
            .map_err(|_| unavailable())?;
        let (code, payload): (i32, Option<String>) =
            sqlx::query_as("SELECT * FROM fedis.review_report($1,$2,$3,$4,$5)")
                .bind(profile.digest.as_slice())
                .bind(id)
                .bind(command)
                .bind(expected)
                .bind(post)
                .fetch_one(&mut *tx)
                .await
                .map_err(|_| unavailable())?;
        match code {
            200 => {
                let body = payload.ok_or_else(unavailable)?;
                tx.commit().await.map_err(|_| unavailable())?;
                Ok((
                    [
                        (header::CACHE_CONTROL, "no-store"),
                        (header::CONTENT_TYPE, "application/json"),
                    ],
                    body,
                )
                    .into_response())
            }
            404 => Err(error(StatusCode::NOT_FOUND)),
            409 => Err(error(StatusCode::CONFLICT)),
            _ => Err(unavailable()),
        }
    };
    tokio::time::timeout(Duration::from_secs(3), operation)
        .await
        .map_err(|_| unavailable())?
}
