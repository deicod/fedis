//! Public Mastodon profile presentation. Follow state always comes from
//! local relationships, never from a remote account or cached profile.
use crate::{
    Instance, database,
    incoming::Service,
    outbound::discovery,
    search::directory::complete_account,
    statuses::{error, status_id},
    verification,
};
use axum::{
    Extension, Json,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, StatusCode as Status, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::time::timeout;
use url::Url;

type Federation = Option<Arc<Service>>;
const BUSY: Status = Status::SERVICE_UNAVAILABLE;
const MISSING: Status = Status::NOT_FOUND;
const CACHE: [(header::HeaderName, &str); 1] = [(header::CACHE_CONTROL, "no-store")];

async fn connection(
    instance: &Instance,
) -> Result<sqlx::pool::PoolConnection<sqlx::Postgres>, Status> {
    let mut conn = instance.pool.acquire().await.map_err(|_| BUSY)?;
    database::check_session(&mut conn, &instance.domain)
        .await
        .map_err(|_| BUSY)?;
    Ok(conn)
}

async fn card(
    instance: &Instance,
    id: i64,
    digest: Option<&[u8]>,
    scope: &str,
) -> Result<Value, Status> {
    let body: Option<String> = sqlx::query_scalar("SELECT fedis.profile_card($1,$2,$3)")
        .bind(id)
        .bind(digest)
        .bind(scope)
        .fetch_one(&mut *connection(instance).await?)
        .await
        .map_err(|_| BUSY)?;
    let mut value = serde_json::from_str(&body.ok_or(MISSING)?).map_err(|_| BUSY)?;
    complete_account(&mut value).ok_or(BUSY)?;
    Ok(value)
}

async fn reader(instance: &Instance, headers: HeaderMap) -> Result<Option<[u8; 32]>, Response> {
    if !headers.contains_key(header::AUTHORIZATION) {
        return Ok(None);
    }
    Ok(Some(
        verification::profile(instance, headers, &["read", "read:accounts"])
            .await?
            .digest,
    ))
}

pub(super) async fn show(
    State(instance): State<Instance>,
    Extension(service): Extension<Federation>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let id = status_id(&raw).ok_or_else(|| error(MISSING))?;
    let token = reader(&instance, headers).await?;
    let digest = token.as_ref().map(|d| d.as_slice());
    let load = || card(&instance, id, digest, "read:accounts");
    let mut account = load().await.map_err(error)?;
    if let Some(service) = service
        && account["acct"].as_str().is_some_and(|s| s.contains('@'))
    {
        refresh(&instance, &service, &account).await;
        account = load().await.map_err(error)?;
    }
    decorate(&instance, std::slice::from_mut(&mut account)).await;
    Ok((CACHE, Json(account)).into_response())
}

pub(super) async fn featured(
    State(instance): State<Instance>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let id = status_id(&raw).ok_or_else(|| error(MISSING))?;
    let token = reader(&instance, headers).await?;
    card(
        &instance,
        id,
        token.as_ref().map(|d| d.as_slice()),
        "read:accounts",
    )
    .await
    .map_err(error)?;
    // Fedis does not store featured hashtags yet.
    Ok((CACHE, Json(json!([]))).into_response())
}

// Do not infer a third party's follower list from private local edges.
pub(super) async fn familiar(
    state: State<Instance>,
    query: RawQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let rows = relations(state, query, headers).await?;
    let result: Vec<_> = rows
        .iter()
        .map(|row| json!({"id":row["id"],"accounts":[]}))
        .collect();
    Ok((CACHE, Json(result)).into_response())
}

pub(super) async fn relationships(
    state: State<Instance>,
    query: RawQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    Ok((CACHE, Json(relations(state, query, headers).await?)).into_response())
}

async fn relations(
    State(instance): State<Instance>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Vec<Value>, Response> {
    let user =
        verification::profile(&instance, headers, &["read", "read:follows", "follow"]).await?;
    let mut ids = Vec::new();
    let mut suspended = None;
    let invalid = || error(Status::BAD_REQUEST);
    for (name, value) in
        url::form_urlencoded::parse(query.as_deref().unwrap_or_default().as_bytes())
    {
        match name.as_ref() {
            "id" | "id[]" => {
                if ids.len() >= 80 {
                    return Err(invalid());
                }
                ids.push(status_id(&value).ok_or_else(invalid)?);
            }
            "with_suspended" => {
                suspended = Some(match (suspended, value.as_ref()) {
                    (None, "true" | "1") => true,
                    (None, "false" | "0") => false,
                    _ => return Err(invalid()),
                })
            }
            _ => (),
        }
    }
    if ids.is_empty() {
        return Err(invalid());
    }
    let rows: Vec<String> = sqlx::query_scalar("SELECT * FROM fedis.read_relationships($1,$2,$3)")
        .bind(user.digest.as_slice())
        .bind(ids)
        .bind(suspended.unwrap_or(false))
        .fetch_all(&mut *connection(&instance).await.map_err(error)?)
        .await
        .map_err(|_| error(BUSY))?;
    let relations: Vec<Value> = rows
        .iter()
        .map(|s| serde_json::from_str(s))
        .collect::<Result<_, _>>()
        .map_err(|_| error(BUSY))?;
    Ok(relations)
}

fn clean(actor: &Url, name: &str, doc: &Value) -> Option<Value> {
    if doc["uri"] != actor.as_str()
        || !doc["acct"].as_str()?.eq_ignore_ascii_case(name)
        || !doc["username"].as_str()?.eq_ignore_ascii_case(name)
        || doc["suspended"] == true
        || !doc["moved"].is_null()
    {
        return None;
    }
    let text = |key: &str, max: usize| {
        doc[key]
            .as_str()
            .filter(|s| s.len() <= max && !s.contains('\0'))
    };
    let count = |key: &str| doc[key].as_u64().unwrap_or_default().min(i32::MAX as u64);
    let link = discovery::endpoint(doc["url"].as_str()?).ok()?;
    if link.origin() != actor.origin() {
        return None;
    }
    let date = chrono::DateTime::parse_from_rfc3339(text("created_at", 64)?).ok()?;
    let mut details = json!({
        "display_name": text("display_name", 1024).unwrap_or(name),
        "note": text("note", 16384).unwrap_or_default(),
        "url": link.as_str(),
        "created_at": date.to_utc().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "bot": doc["bot"].as_bool().unwrap_or(false),
        "locked": doc["locked"].as_bool().unwrap_or(false),
        "followers_count": count("followers_count"),
        "following_count": count("following_count"),
        "statuses_count": count("statuses_count")
    });
    for key in ["avatar", "header"] {
        if let Some(url) = text(&format!("{key}_static"), 2048).or_else(|| text(key, 2048))
            && discovery::endpoint(url).is_ok()
        {
            details[key] = json!(url);
        }
    }
    Some(details)
}

async fn claim(instance: &Instance, id: i64, token: Option<&[u8]>) -> Option<Url> {
    let uri: Option<String> = sqlx::query_scalar("SELECT fedis.claim_profile($1,$2,$3)")
        .bind(id)
        .bind(token)
        .bind(token.is_some())
        .fetch_one(&mut *connection(instance).await.ok()?)
        .await
        .ok()?;
    discovery::endpoint(&uri?).ok()
}

pub(crate) async fn refresh(instance: &Instance, service: &Service, account: &Value) {
    let _ = timeout(Duration::from_secs(3), async {
        let id = status_id(account["id"].as_str()?)?;
        let handle = account["acct"].as_str()?;
        let (name, host) = discovery::account(handle, &instance.domain).ok()?;
        let actor = claim(instance, id, None).await?;
        if actor.domain() != Some(host) || account["uri"] != actor.as_str() {
            return None;
        }
        let doc = service.transport.public_profile(&actor, name).await?;
        // A mismatched or suspended identity invalidates the displayed card.
        let data = clean(&actor, name, &doc);
        sqlx::query("SELECT fedis.save_profile($1,$2,$3,$4)")
            .bind(id)
            .bind(actor.as_str())
            .bind(handle)
            .bind(data.map(|v| v.to_string()))
            .execute(&mut *connection(instance).await.ok()?)
            .await
            .ok()
    })
    .await;
}

async fn details(
    instance: &Instance,
    ids: &[i64],
) -> Result<Vec<(i64, String, String, String)>, Status> {
    sqlx::query_as("SELECT * FROM fedis.profile_details($1)")
        .bind(ids)
        .fetch_all(&mut *connection(instance).await?)
        .await
        .map_err(|_| BUSY)
}

// Ordinary searches only consult cached fields for already authorized rows.
pub(crate) async fn decorate(instance: &Instance, accounts: &mut [Value]) {
    let ids: Vec<_> = accounts
        .iter()
        .filter(|a| a["acct"].as_str().is_some_and(|s| s.contains('@')))
        .filter_map(|a| status_id(a["id"].as_str()?))
        .collect();
    if ids.is_empty() {
        return;
    }
    let Ok(rows) = details(instance, &ids).await else {
        return;
    };
    for (id, actor, handle, body) in rows {
        let Some(account) = accounts.iter_mut().find(|a| {
            a["id"].as_str().and_then(status_id) == Some(id)
                && a["uri"] == actor
                && a["acct"] == handle
        }) else {
            continue;
        };
        let Ok(Value::Object(mut fields)) = serde_json::from_str(&body) else {
            continue;
        };
        for key in ["avatar", "header"] {
            if fields.remove(key).is_some_and(|v| v.is_string())
                && cfg!(all(target_os = "linux", target_arch = "x86_64"))
            {
                let url = format!(
                    "https://{}/api/v1/accounts/{id}/images/{key}",
                    instance.domain
                );
                account[key] = json!(url);
                account[format!("{key}_static")] = json!(url);
            }
        }
        if let Some(object) = account.as_object_mut() {
            object.extend(fields);
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) async fn image(
    State(instance): State<Instance>,
    Extension(service): Extension<Federation>,
    Path((raw, kind)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    use crate::{domain_policy::Operation, media::images, outbound};
    let missing = || error(MISSING);
    let id = status_id(&raw).ok_or_else(missing)?;
    if !matches!(kind.as_str(), "avatar" | "header") {
        return Err(missing());
    }
    let service = service.ok_or_else(missing)?;
    let token = reader(&instance, headers).await?;
    let source = || async {
        card(
            &instance,
            id,
            token.as_ref().map(|d| d.as_slice()),
            "read:accounts",
        )
        .await?;
        let (_, uri, _, body) = details(&instance, &[id]).await?.pop().ok_or(MISSING)?;
        let data: Value = serde_json::from_str(&body).map_err(|_| MISSING)?;
        let actor = discovery::endpoint(&uri).map_err(|_| MISSING)?;
        let src = discovery::endpoint(data[&kind].as_str().ok_or(MISSING)?).map_err(|_| MISSING)?;
        service
            .transport
            .check(&actor, &src, Operation::Media)
            .await
            .map_err(|_| MISSING)?;
        Ok::<_, Status>((actor, src))
    };
    let (actor, src) = source().await.map_err(error)?;
    let download = async {
        loop {
            match service.transport.profile_image(&actor, &src).await {
                Ok(response) if response.status() == 200 => return Ok(response.into_body()),
                // Avatar and header requests often share one CDN connection slot.
                Err(outbound::Error::Busy) => tokio::time::sleep(Duration::from_millis(100)).await,
                _ => return Err(MISSING),
            }
        }
    };
    let bytes = timeout(Duration::from_secs(5), download)
        .await
        .map_err(|_| error(BUSY))?
        .map_err(error)?;
    #[cfg(test)]
    let executable = std::path::PathBuf::from("target/debug/fedis")
        .canonicalize()
        .unwrap();
    #[cfg(not(test))]
    let executable = std::env::current_exe().map_err(|_| error(BUSY))?;
    let output = images::normalize(&executable, &bytes)
        .await
        .map_err(|_| missing())?;
    if source().await.map_err(error)? != (actor, src) {
        return Err(missing());
    }
    Ok((
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "private, no-store"),
        ],
        output.preview.bytes,
    )
        .into_response())
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
pub(super) async fn image() -> Response {
    error(MISSING)
}

// Fetch at most the first Mastodon outbox page. Only the authenticated
// account timeline can request backfill. Pagination and search stay local.
pub(super) async fn recent(instance: &Instance, service: &Service, id: i64, token: &[u8]) {
    let _ = timeout(Duration::from_secs(6), outbox(instance, service, id, token)).await;
}

async fn outbox(instance: &Instance, service: &Service, id: i64, token: &[u8]) -> Option<()> {
    use crate::outbound::Request;
    let actor = claim(instance, id, Some(token)).await?;
    if actor.query().is_some() || actor.domain() == Some(instance.domain.as_str()) {
        return None;
    }
    let signer = service
        .load_signer(&format!("https://{}/actor", instance.domain))
        .await
        .ok()?;
    let request = || Request::SignedGet {
        signer: signer.clone(),
    };
    let doc: Value = discovery::read(&service.transport, &actor, request())
        .await
        .ok()?;
    let collection = format!("{}/outbox", actor.as_str().trim_end_matches('/'));
    if doc["id"] != actor.as_str()
        || doc["outbox"] != collection
        || doc["suspended"] == true
        || !doc["movedTo"].is_null()
    {
        return None;
    }
    let url = discovery::endpoint(&format!("{collection}?page=true")).ok()?;
    let page: Value = discovery::read(&service.transport, &url, request())
        .await
        .ok()?;
    if page["id"] != url.as_str()
        || page["partOf"] != collection
        || page["type"] != "OrderedCollectionPage"
    {
        return None;
    }
    let mut conn = connection(instance).await.ok()?;
    for activity in page["orderedItems"].as_array()?.iter().take(20) {
        let note = &activity["object"];
        if activity["type"] != "Create"
            || activity["actor"] != actor.as_str()
            || note["type"] != "Note"
            || note["attributedTo"] != actor.as_str()
            || !note["inReplyTo"].is_null()
            || ![&activity["id"], &note["id"]].iter().all(|v| {
                v.as_str()
                    .and_then(|raw| discovery::endpoint(raw).ok())
                    .is_some_and(|url| url.origin() == actor.origin())
            })
        {
            continue;
        }
        // Separate transactions prevent a malformed item spoiling its siblings.
        let _ = sqlx::query("SELECT fedis.profile_create($1,$2,$3,$4)")
            .bind(id)
            .bind(token)
            .bind(actor.as_str())
            .bind(activity.to_string())
            .execute(&mut *conn)
            .await;
    }
    Some(())
}
