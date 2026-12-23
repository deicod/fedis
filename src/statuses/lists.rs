use super::*;
use crate::pagination::{Cursor, Request};
use axum::{
    extract::{Path, RawQuery},
    http::Method,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    title: String,
    #[serde(default)]
    exclusive: bool,
    replies_policy: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Members {
    account_ids: Vec<String>,
}

fn input(headers: &HeaderMap, body: &[u8]) -> Option<Value> {
    let media = headers
        .get(header::CONTENT_TYPE)?
        .to_str()
        .ok()?
        .split(';')
        .next()?
        .trim();
    if media.eq_ignore_ascii_case("application/json") {
        return serde_json::from_slice(body).ok();
    }
    if !media.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        return None;
    }
    let mut fields = json!({});
    let mut ids = Vec::new();
    for (key, value) in url::form_urlencoded::parse(body) {
        if fields.get(key.as_ref()).is_some() || value.contains('\u{fffd}') {
            return None;
        }
        match key.as_ref() {
            "account_ids[]" => ids.push(value.into_owned()),
            "exclusive" => fields["exclusive"] = Value::Bool(value.parse().ok()?),
            "title" | "replies_policy" => fields[key.as_ref()] = Value::String(value.into_owned()),
            _ => return None,
        }
    }
    if !ids.is_empty() {
        fields["account_ids"] = json!(ids);
    }
    Some(fields)
}

pub(crate) async fn change(
    State(instance): State<Instance>,
    path: Option<Path<String>>,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let invalid = || error(StatusCode::UNPROCESSABLE_ENTITY);
    let fields = input(&headers, &body)
        .filter(Value::is_object)
        .ok_or_else(invalid)?;
    let profile = verification::profile(&instance, headers, &["write"]).await?;
    let mut ids = Vec::new();
    let mut title = String::new();
    let mut exclusive = false;
    let mut policy = "list".to_owned();
    let target = if let Some(Path(raw)) = path {
        let id = status_id(&raw).ok_or_else(|| error(StatusCode::NOT_FOUND))?;
        let members: Members = serde_json::from_value(fields).map_err(|_| invalid())?;
        if !(1..=64).contains(&members.account_ids.len()) {
            return Err(invalid());
        }
        for raw in members.account_ids {
            ids.push(status_id(&raw).ok_or_else(invalid)?);
        }
        Some(id)
    } else {
        let settings: Settings = serde_json::from_value(fields).map_err(|_| invalid())?;
        title = settings.title;
        exclusive = settings.exclusive;
        if let Some(value) = settings.replies_policy {
            policy = value;
        }
        if title.trim().is_empty()
            || title.contains('\0')
            || title.chars().count() > 100
            || !matches!(policy.as_str(), "list" | "none" | "followed")
        {
            return Err(invalid());
        }
        None
    };
    let update = async {
        let mut conn = instance.pool.acquire().await.map_err(|_| ())?;
        crate::database::check_session(&mut conn, &instance.domain)
            .await
            .map_err(|_| ())?;
        sqlx::query_scalar::<_, i64>("SELECT fedis.change_list($1,$2,$3,$4,$5,$6,$7)")
            .bind(profile.digest.as_slice())
            .bind(target)
            .bind(&title)
            .bind(exclusive)
            .bind(&policy)
            .bind(ids)
            .bind(method == Method::POST)
            .fetch_one(&mut *conn)
            .await
            .map_err(|_| ())
    };
    let id = match tokio::time::timeout(Duration::from_secs(3), update).await {
        Ok(Ok(-1)) => return Err(error(StatusCode::FORBIDDEN)),
        Ok(Ok(-2)) => return Err(invalid()),
        Ok(Ok(0)) => return Err(error(StatusCode::NOT_FOUND)),
        Ok(Ok(id)) => id,
        _ => return Err(error(StatusCode::SERVICE_UNAVAILABLE)),
    };
    let result = if target.is_some() {
        json!({})
    } else {
        json!({"id":id.to_string(),"title":title,"exclusive":exclusive,"replies_policy":policy})
    };
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)).into_response())
}

pub(crate) async fn index(
    State(instance): State<Instance>,
    path: Option<Path<String>>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let view = match path {
        None => View::Owned,
        Some(Path(raw)) => {
            View::Containing(status_id(&raw).ok_or_else(|| error(StatusCode::NOT_FOUND))?)
        }
    };
    read(instance, headers, query, view).await
}

pub(crate) async fn members(
    State(instance): State<Instance>,
    Path(raw): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let id = status_id(&raw).ok_or_else(|| error(StatusCode::NOT_FOUND))?;
    read(instance, headers, query, View::Members(id)).await
}

enum View {
    Owned,
    Containing(i64),
    Members(i64),
}

async fn read(
    instance: Instance,
    headers: HeaderMap,
    query: Option<String>,
    view: View,
) -> Result<Response, Response> {
    let profile = verification::profile(&instance, headers, &["read"]).await?;
    let (path, target) = match view {
        View::Owned => ("lists".to_owned(), None),
        View::Containing(id) => (format!("accounts/{id}/lists"), Some(id)),
        View::Members(id) => (format!("lists/{id}/accounts"), Some(id)),
    };
    let accounts = matches!(view, View::Members(_));
    let query = query.as_deref().unwrap_or_default();
    let request = if accounts {
        Request::list_members(query)
    } else {
        Request::parse(query)
    }
    .ok_or_else(|| error(StatusCode::BAD_REQUEST))?;
    let unavailable = || error(StatusCode::SERVICE_UNAVAILABLE);
    let endpoint = url::Url::parse(&format!("https://{}/api/v1/{path}", instance.domain))
        .map_err(|_| unavailable())?;
    let load = async {
        let mut conn = instance.pool.acquire().await.map_err(|_| unavailable())?;
        crate::database::check_session(&mut conn, &instance.domain)
            .await
            .map_err(|_| unavailable())?;
        let digest = profile.digest.as_slice();
        if accounts
            && !sqlx::query_scalar::<_, bool>("SELECT fedis.owns_list($1,$2)")
                .bind(digest)
                .bind(target)
                .fetch_one(&mut *conn)
                .await
                .map_err(|_| unavailable())?
        {
            return Err(error(StatusCode::NOT_FOUND));
        }
        let mut page = request
            .page(async move |scan| {
                let sql = if accounts {
                    "SELECT * FROM fedis.list_accounts($1,$2,$3,$4,$5,$6)"
                } else {
                    "SELECT * FROM fedis.account_lists($1,$2,$3,$4,$5,$6)"
                };
                let rows = sqlx::query_as::<_, (i64, Option<String>)>(sql)
                    .bind(profile.digest.as_slice())
                    .bind(target)
                    .bind(scan.above.map_or(0, Cursor::get))
                    .bind(scan.below.map(Cursor::get))
                    .bind(scan.ascending)
                    .bind(scan.limit as i32)
                    .fetch_all(&mut *conn)
                    .await
                    .map_err(|_| ())?;
                rows.into_iter()
                    .map(|(id, body)| {
                        let mut value = body
                            .as_deref()
                            .map(serde_json::from_str)
                            .transpose()
                            .map_err(|_| ())?;
                        if accounts && let Some(account) = &mut value {
                            crate::search::directory::complete_account(account).ok_or(())?;
                        }
                        Ok::<_, ()>((Cursor::new(id).ok_or(())?, value))
                    })
                    .collect()
            })
            .await
            .map_err(|_| unavailable())?;
        if accounts {
            crate::profiles::decorate(&instance, &mut page.items).await;
        }
        Ok(page)
    };
    let page = tokio::time::timeout(Duration::from_secs(3), load)
        .await
        .map_err(|_| unavailable())??;
    page_response(page, endpoint, false)
}
