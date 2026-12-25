//! Public Mastodon profile presentation. Follow state always comes from
//! local relationships, never from a remote account or cached profile.
use crate::{
    Instance, database,
    incoming::Service,
    outbound::{Transport, discovery},
    search::directory::complete_account,
    statuses::{People, error, people, status_id},
    verification,
};
use axum::{
    Extension, Json,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, StatusCode as Status, header},
    response::{IntoResponse, Response},
    routing::{MethodRouter, get},
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::time::timeout;
use url::Url;

type Federation = Option<Arc<Service>>;
const BUSY: Status = Status::SERVICE_UNAVAILABLE;
const MISSING: Status = Status::NOT_FOUND;
const CACHE: [(header::HeaderName, &str); 1] = [(header::CACHE_CONTROL, "no-store")];

pub(crate) async fn connection(
    instance: &Instance,
) -> Result<sqlx::pool::PoolConnection<sqlx::Postgres>, Status> {
    checked_connection(&instance.pool, &instance.domain).await
}

async fn checked_connection(
    pool: &sqlx::PgPool,
    domain: &str,
) -> Result<sqlx::pool::PoolConnection<sqlx::Postgres>, Status> {
    let mut conn = pool.acquire().await.map_err(|_| BUSY)?;
    database::check_session(&mut conn, domain)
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
    if account["acct"].as_str().is_some_and(|s| s.contains('@')) {
        decorate(&instance, std::slice::from_mut(&mut account)).await;
    }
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

/// Only the acting profile sees whom it follows and who follows it. For
/// everybody else a profile looks as if it had chosen to hide both.
pub(super) fn connections(list: People) -> MethodRouter<Instance> {
    get(
        async move |State(instance): State<Instance>,
                    Path(raw): Path<String>,
                    RawQuery(query): RawQuery,
                    headers: HeaderMap|
                    -> Result<Response, Response> {
            let id = status_id(&raw).ok_or_else(|| error(MISSING))?;
            let scope = "read:accounts";
            let mut digest = None;
            if headers.contains_key(header::AUTHORIZATION) {
                let user = verification::profile(&instance, headers, &["read", scope]).await?;
                if user.id == id {
                    let part = match list {
                        People::Followers => "followers",
                        _ => "following",
                    };
                    let path = format!("accounts/{id}/{part}");
                    return people(instance, user, query, path, list).await;
                }
                digest = Some(user.digest);
            }
            let digest = digest.as_ref().map(|d| d.as_slice());
            card(&instance, id, digest, scope).await.map_err(error)?;
            Ok((CACHE, Json(json!([]))).into_response())
        },
    )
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
    // Mastodon keeps four of them. Other servers allow a few more.
    let fields: Vec<_> = doc["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|field| {
            let part = |key: &str, max: usize| {
                field[key]
                    .as_str()
                    .filter(|s| s.len() <= max && !s.contains('\0') && !s.trim().is_empty())
            };
            Some(json!({"name": part("name", 1024)?, "value": part("value", 2048)?}))
        })
        .take(8)
        .collect();
    let mut details = json!({
        "display_name": text("display_name", 1024).unwrap_or(name),
        "note": text("note", 16384).unwrap_or_default(),
        "url": link.as_str(),
        "created_at": date.to_utc().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "bot": doc["bot"].as_bool().unwrap_or(false),
        "locked": doc["locked"].as_bool().unwrap_or(false),
        "followers_count": count("followers_count"),
        "following_count": count("following_count"),
        "statuses_count": count("statuses_count"),
        "fields": fields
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

pub(crate) async fn refresh(instance: &Instance, service: &Service, account: &Value) {
    if let (Some(id), Some(handle), Some(uri)) = (
        account["id"].as_str().and_then(status_id),
        account["acct"].as_str(),
        account["uri"].as_str(),
    ) {
        refresh_actor(
            &instance.pool,
            &instance.domain,
            &service.transport,
            id,
            handle,
            uri,
        )
        .await;
    }
}

// Only verified local bindings may supply a profile. No database connection
// is held during the network request, including for newly imported boosts.
pub(crate) async fn refresh_actor(
    pool: &sqlx::PgPool,
    domain: &str,
    transport: &Transport,
    id: i64,
    handle: &str,
    uri: &str,
) {
    let _ = timeout(Duration::from_secs(3), async {
        let (name, host) = discovery::account(handle, domain).ok()?;
        // Concurrent profile and image reads should see the completed
        // refresh. Bound local coordination even for many distinct actors.
        // The database lease still limits lookups across server processes.
        static READS: [tokio::sync::Mutex<()>; 257] =
            [const { tokio::sync::Mutex::const_new(()) }; 257];
        let _guard = READS[id as usize % READS.len()].lock().await;
        let current: Option<String> =
            sqlx::query_scalar("SELECT fedis.claim_profile($1,NULL,false)")
                .bind(id)
                .fetch_one(&mut *checked_connection(pool, domain).await.ok()?)
                .await
                .ok()?;
        let actor = discovery::endpoint(&current?).ok()?;
        if actor.domain() != Some(host) || uri != actor.as_str() {
            return None;
        }
        let doc = transport.public_profile(&actor, name).await?;
        // A mismatched or suspended identity invalidates the displayed card.
        let data = clean(&actor, name, &doc);
        sqlx::query("SELECT fedis.save_profile($1,$2,$3,$4)")
            .bind(id)
            .bind(actor.as_str())
            .bind(handle)
            .bind(data.map(|v| v.to_string()))
            .execute(&mut *checked_connection(pool, domain).await.ok()?)
            .await
            .ok()
    })
    .await;
}

// The status endpoint already returns the origin's own public account.
// Validate it just like a lookup. Keep only the allowlisted fields and
// require the database to match the verified handle before saving.
pub(crate) async fn seed<'a>(
    instance: &Instance,
    origin: &str,
    accounts: impl Iterator<Item = (Url, &'a Value)>,
) {
    let mut seen = std::collections::HashSet::new();
    let cards: Vec<_> = accounts
        .filter_map(|(actor, doc)| {
            if actor.origin().ascii_serialization() != origin || seen.contains(&actor) {
                return None;
            }
            let name = doc["acct"].as_str()?;
            // Partial status accounts must not suppress a full lookup with
            // invented zero counts or an absent avatar.
            if !["followers_count", "following_count", "statuses_count"]
                .iter()
                .all(|key| doc[key].is_u64())
            {
                return None;
            }
            let details = clean(&actor, name, doc)?;
            details["avatar"].as_str()?;
            let handle = format!("{}@{}", name.to_ascii_lowercase(), actor.domain()?);
            let card = json!({"actor":actor.as_str(),"handle":handle,"details":details});
            seen.insert(actor);
            Some(card)
        })
        .take(64)
        .collect();
    if !cards.is_empty()
        && let Ok(mut db) = connection(instance).await
    {
        let _ = sqlx::query("SELECT fedis.seed_profiles($1)")
            .bind(Value::Array(cards).to_string())
            .execute(&mut *db)
            .await;
    }
}

async fn details(
    instance: &Instance,
    ids: &[i64],
    directory: bool,
) -> Result<Vec<(i64, String, String, String)>, Status> {
    sqlx::query_as(if directory {
        "SELECT * FROM fedis.directory_details($1)"
    } else {
        "SELECT * FROM fedis.profile_details($1)"
    })
    .bind(ids)
    .fetch_all(&mut *connection(instance).await?)
    .await
    .map_err(|_| BUSY)
}

// Ordinary searches only consult cached fields for already authorized rows.
pub(crate) async fn decorate(instance: &Instance, accounts: &mut [Value]) {
    let ids: Vec<_> = accounts
        .iter()
        .filter_map(|a| status_id(a["id"].as_str()?))
        .collect();
    if ids.is_empty() {
        return;
    }
    let Ok(rows) = details(instance, &ids, true).await else {
        return;
    };
    for (id, actor, handle, body) in rows {
        let matches = |a: &&mut Value| {
            a["id"].as_str().and_then(status_id) == Some(id)
                && a["uri"] == actor
                && a["acct"] == handle
        };
        let Ok(Value::Object(mut fields)) = serde_json::from_str(&body) else {
            continue;
        };
        if handle.contains('@') {
            for key in ["avatar", "header"] {
                if fields.remove(key).is_some_and(|v| v.is_string())
                    && cfg!(all(target_os = "linux", target_arch = "x86_64"))
                {
                    let url = format!(
                        "https://{}/api/v1/accounts/{id}/images/{key}",
                        instance.domain
                    );
                    fields.insert(key.into(), json!(url));
                    fields.insert(format!("{key}_static"), json!(url));
                }
            }
        }
        for account in accounts.iter_mut().filter(matches) {
            if let Some(object) = account.as_object_mut() {
                object.extend(fields.clone());
            }
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) async fn image(
    State(instance): State<Instance>,
    Extension(service): Extension<Federation>,
    Extension(uploads): Extension<crate::uploads::Service>,
    Path((raw, kind)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    use crate::{domain_policy::Operation, uploads::files::picture};
    let missing = || error(MISSING);
    let id = status_id(&raw).ok_or_else(missing)?;
    if !matches!(kind.as_str(), "avatar" | "header") {
        return Err(missing());
    }
    let service = service.ok_or_else(missing)?;
    let token = reader(&instance, headers.clone()).await?;
    let source = async |allow_refresh: bool| {
        let account = card(
            &instance,
            id,
            token.as_ref().map(|d| d.as_slice()),
            "read:accounts",
        )
        .await?;
        let mut rows = details(&instance, &[id], false).await?;
        // Never fetch a stale image source. Revalidate the public card on
        // demand, subject to the same per-account lease as a profile read.
        if rows.is_empty()
            && allow_refresh
            && account["acct"].as_str().is_some_and(|s| s.contains('@'))
        {
            refresh(&instance, &service, &account).await;
            rows = details(&instance, &[id], false).await?;
        }
        let (_, uri, _, body) = rows.pop().ok_or(MISSING)?;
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
    let (actor, src) = source(true).await.map_err(error)?;
    let response = picture(&instance, &service, &uploads, &headers, &actor, &src)
        .await
        .map_err(error)?;
    if source(false).await.map_err(error)? != (actor, src) {
        return Err(missing());
    }
    Ok(response)
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
pub(super) async fn image() -> Response {
    error(MISSING)
}

mod history;
pub(super) use history::{public_or_unlisted, recent};
