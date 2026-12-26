use crate::{Instance, database, search::Executor, statuses::error, verification::bearer};
use axum::{
    Json,
    extract::{RawQuery, State},
    http::{HeaderMap, StatusCode as Status, header},
    response::{IntoResponse, Response},
    routing::{MethodRouter, get},
};
use chrono::{DateTime, SecondsFormat};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::Connection;
use std::{sync::Arc, time::Duration};

// Directory rows omit profile media and bios. Use the same public defaults
// and local account timestamp as status authors, also for newly resolved hits.
pub(crate) fn complete_account(account: &mut Value) -> Option<()> {
    let id = account["id"].as_str()?.parse::<i64>().ok()?;
    let created = DateTime::from_timestamp_millis(id >> 16)?;
    let fields = account.as_object_mut()?;
    fields
        .entry("created_at")
        .or_insert_with(|| Value::String(created.to_rfc3339_opts(SecondsFormat::Millis, true)));
    for key in ["avatar", "avatar_static", "header", "header_static", "note"] {
        fields
            .entry(key)
            .or_insert_with(|| Value::String(String::new()));
    }
    for key in ["emojis", "fields"] {
        fields
            .entry(key)
            .or_insert_with(|| Value::Array(Vec::new()));
    }
    Some(())
}

pub(super) fn account_page(payload: &str) -> Option<Value> {
    let mut rows: Value = serde_json::from_str(payload).ok()?;
    for account in rows.as_array_mut()? {
        complete_account(account)?;
    }
    Some(rows)
}

pub(super) struct Page {
    pub(super) term: String,
    pub(super) limit: i32,
    pub(super) offset: i32,
    pub(super) following: bool,
    pub(super) resolve: bool,
}

impl Page {
    /// The page of a profile here finds the same as its full handle.
    pub(super) fn recognize(&mut self, domain: &str) {
        if !self.resolve {
            return;
        }
        if let Some(name) = crate::addresses::person(&self.term, domain) {
            self.term = format!("@{name}@{domain}");
        } else if let Some((handle, None)) = crate::addresses::guest(&self.term, domain) {
            self.term = format!("@{handle}");
        }
    }
}

pub(super) fn parse(raw: &str, lookup: bool) -> Option<Page> {
    if raw.len() > 4096 {
        return None;
    }
    let mut params = std::collections::HashMap::new();
    for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        if params.insert(key, value).is_some() {
            return None;
        }
    }
    let term = params.get(if lookup { "acct" } else { "q" })?.trim();
    if term.is_empty() || term.len() > 1024 || term.contains('\0') {
        return None;
    }
    if lookup {
        return Some(Page {
            term: term.into(),
            limit: 1,
            offset: 0,
            following: false,
            resolve: false,
        });
    }
    let limit: i32 = params
        .get("limit")
        .map_or("20", |s| s.as_ref())
        .parse()
        .ok()?;
    let offset = params
        .get("offset")
        .map_or("0", |s| s.as_ref())
        .parse()
        .ok()?;
    let following = match params.get("following").map(|v| v.as_ref()) {
        Some("true" | "1") => true,
        None | Some("false" | "0") => false,
        _ => return None,
    };
    let resolve = match params.get("resolve").map(|v| v.as_ref()) {
        Some("true") => true,
        None | Some("false") => false,
        _ => return None,
    };
    (limit > 0 && (0..=1000).contains(&offset)).then(|| Page {
        term: term.into(),
        limit: limit.min(40),
        offset,
        following,
        resolve,
    })
}

pub(crate) fn route(
    executor: Arc<Executor>,
    lookup: bool,
    federation: Option<Arc<crate::incoming::Service>>,
) -> MethodRouter<Instance> {
    get(
        move |State(instance): State<Instance>, headers: HeaderMap, RawQuery(raw): RawQuery| {
            let executor = executor.clone();
            let federation = federation.clone();
            async move {
                let digest = if headers.contains_key(header::AUTHORIZATION) || !lookup {
                    Some(
                        Sha256::digest(
                            bearer(&headers).ok_or_else(|| error(Status::UNAUTHORIZED))?,
                        )
                        .to_vec(),
                    )
                } else {
                    None
                };
                let mut page = parse(raw.as_deref().unwrap_or_default(), lookup)
                    .ok_or_else(|| error(Status::BAD_REQUEST))?;
                page.recognize(&instance.domain);
                let unavailable = || error(Status::SERVICE_UNAVAILABLE);
                let _slot = executor.slots.try_acquire().map_err(|_| unavailable())?;
                let query = async {
                    let mut conn = instance.pool.acquire().await.map_err(|_| ())?;
                    database::check_session(&mut conn, &instance.domain)
                        .await
                        .map_err(|_| ())?;
                    let mut tx = conn.begin().await.map_err(|_| ())?;
                    sqlx::query("SET LOCAL statement_timeout = '750ms'")
                        .execute(&mut *tx)
                        .await
                        .map_err(|_| ())?;
                    let result: (i32, Option<String>) =
                        sqlx::query_as("SELECT * FROM fedis.account_page($1,$2,$3,$4,$5,$6)")
                            .bind(&digest)
                            .bind(&page.term)
                            .bind(if lookup { "lookup" } else { "search" })
                            .bind(page.following)
                            .bind(page.limit)
                            .bind(page.offset)
                            .fetch_one(&mut *tx)
                            .await
                            .map_err(|_| ())?;
                    tx.commit().await.map_err(|_| ())?;
                    Ok::<_, ()>(result)
                };
                let (code, payload) = tokio::time::timeout(Duration::from_secs(2), query)
                    .await
                    .map_err(|_| unavailable())?
                    .map_err(|_| unavailable())?;
                let Some(payload) = payload else {
                    return Err(error(
                        Status::from_u16(code as u16).unwrap_or(Status::SERVICE_UNAVAILABLE),
                    ));
                };
                let mut rows = account_page(&payload).ok_or_else(unavailable)?;
                if page.resolve
                    && page.offset == 0
                    && super::resolution::candidate(&page.term, &instance.domain)
                    && let Some(service) = &federation
                    && let Some(digest) = digest
                {
                    let signer = service
                        .load_signer(&format!("https://{}/actor", instance.domain))
                        .await
                        .map_err(|_| unavailable())?;
                    let resolver = super::Resolver {
                        transport: &service.transport,
                        signer: &signer,
                        executor: &executor,
                    };
                    rows = match resolver
                        .fetch_profile(
                            &digest,
                            &page.term,
                            true,
                            page.following,
                            &instance,
                            service,
                        )
                        .await
                        .map_err(|_| unavailable())?
                    {
                        Some(hit) => serde_json::json!([hit["account"]]),
                        None => serde_json::json!([]),
                    };
                }
                if let Some(accounts) = rows.as_array_mut() {
                    crate::profiles::decorate(&instance, accounts).await;
                }
                if lookup {
                    rows = rows
                        .get_mut(0)
                        .ok_or_else(|| error(Status::NOT_FOUND))?
                        .take();
                }
                Ok::<Response, Response>(
                    ([(header::CACHE_CONTROL, "no-store")], Json(rows)).into_response(),
                )
            }
        },
    )
}
