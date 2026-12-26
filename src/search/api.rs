use super::{Comparison, Executor, Predicate, Resolver, Scope, Search, directory, resolution};
use crate::{Instance, database, incoming::Service, statuses::error, verification::bearer};
use axum::{
    Json,
    extract::{RawQuery, State},
    http::{HeaderMap, StatusCode as Status, header},
    response::{IntoResponse, Response},
    routing::{MethodRouter, get},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::Connection;
use std::{sync::Arc, time::Duration};

struct Request {
    page: directory::Page,
    kind: Option<String>,
    reviewed: bool,
    offset_supplied: bool,
    account: Option<i64>,
    min: Option<i64>,
    max: Option<i64>,
}

impl Request {
    fn parse(raw: &str) -> Option<Self> {
        let mut page = directory::parse(raw, false)?;
        let params = url::form_urlencoded::parse(raw.as_bytes())
            .collect::<std::collections::HashMap<_, _>>();
        let kind = params.get("type").map(|s| s.to_string());
        match kind.as_deref() {
            Some("accounts" | "statuses" | "hashtags") => (),
            None => page.offset = 0,
            _ => return None,
        }
        let reviewed = match params.get("exclude_unreviewed").map(|v| v.as_ref()) {
            Some("true" | "1") => true,
            None | Some("false" | "0") => false,
            _ => return None,
        };
        let id = |name: &str| {
            params
                .get(name)
                .map(|s| s.parse::<i64>())
                .transpose()
                .ok()
                .filter(|v| v.is_none_or(|id| id > 0))
        };
        Some(Self {
            page,
            kind,
            reviewed,
            offset_supplied: params.contains_key("offset"),
            account: id("account_id")?,
            min: id("min_id")?,
            max: id("max_id")?,
        })
    }
    fn wants(&self, kind: &str) -> bool {
        self.kind.as_deref().is_none_or(|s| s == kind)
    }
    fn accepts(&self, status: &Value) -> bool {
        let Some(id) = status["id"].as_str().and_then(|v| v.parse::<i64>().ok()) else {
            return false;
        };
        self.account.is_none_or(|a| {
            status["account"]["id"]
                .as_str()
                .and_then(|v| v.parse().ok())
                == Some(a)
        }) && self.min.is_none_or(|m| id >> 16 > m >> 16)
            && self.max.is_none_or(|m| id >> 16 < m >> 16)
    }
}

impl Search {
    fn filters(&self) -> String {
        let filters: Vec<_> = self
            .clauses
            .iter()
            .map(|(neg, p)| {
                let (op, val) = match p {
                    Predicate::Term(v) => ("term", v),
                    Predicate::Phrase(v) => ("phrase", v),
                    Predicate::Tag(v) => ("tag", v),
                    Predicate::Author(v) => ("author", v),
                    Predicate::Language(v) => ("language", v),
                    Predicate::Property(v) => ("property", v),
                    Predicate::Date(cmp, zone, date) => {
                        let op = match cmp {
                            Comparison::Before => "before",
                            Comparison::During => "during",
                            Comparison::After => "after",
                        };
                        return json!({"op":op,"val":date.to_string(),"zone":zone.name(),"neg":neg});
                    }
                };
                json!({"op":op,"val":val,"neg":neg})
            })
            .collect();
        Value::Array(filters).to_string()
    }
}

const BUSY: Status = Status::SERVICE_UNAVAILABLE;

async fn local(
    instance: &Instance,
    req: &Request,
    digest: Option<&[u8]>,
    denied: &[String],
) -> Result<Value, Status> {
    let p = &req.page;
    let mut conn = instance.pool.acquire().await.map_err(|_| BUSY)?;
    database::check_session(&mut conn, &instance.domain)
        .await
        .map_err(|_| BUSY)?;
    let mut tx = conn.begin().await.map_err(|_| BUSY)?;
    sqlx::query("SET LOCAL statement_timeout = '750ms'")
        .execute(&mut *tx)
        .await
        .map_err(|_| BUSY)?;
    let username: Option<String> =
        sqlx::query_scalar("SELECT username FROM fedis.verify_token($1)")
            .bind(digest)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| BUSY)?
            .flatten();
    if username.is_none() && (req.offset_supplied || p.resolve || p.following) {
        return Err(Status::UNAUTHORIZED);
    }
    // account_page validates both app and user scopes, even on tag-only searches.
    let (code, rows): (i32, Option<String>) =
        sqlx::query_as("SELECT * FROM fedis.account_page($1,$2,'combined',$3,$4,$5,$6)")
            .bind(digest)
            .bind(req.wants("accounts").then_some(&p.term))
            .bind(p.following)
            .bind(p.limit)
            .bind(p.offset)
            .bind(denied)
            .fetch_one(&mut *tx)
            .await
            .map_err(|_| BUSY)?;
    let rows = rows.ok_or_else(|| Status::from_u16(code as u16).unwrap_or(BUSY))?;
    let accounts = directory::account_page(&rows).ok_or(BUSY)?;
    let mut hashtags = Vec::new();
    if req.wants("hashtags") {
        let tags: Vec<String> =
            sqlx::query_scalar("SELECT * FROM fedis.tag_page($1,$2,$3,$4,$5,$6)")
                .bind(username.as_ref().and(digest))
                .bind(&p.term)
                .bind(req.reviewed)
                .bind(p.limit)
                .bind(p.offset)
                .bind(denied)
                .fetch_all(&mut *tx)
                .await
                .map_err(|_| BUSY)?;
        for name in tags {
            hashtags.push(json!({"name":name,"url":format!("https://{}/tags/{}",instance.domain,name),"history":[]}));
        }
    }
    let mut statuses = Vec::new();
    if req.wants("statuses")
        && let Some(user) = username
    {
        let query = Search::parse(
            &p.term,
            &user,
            &instance.domain,
            None,
            p.limit as u32,
            p.offset as u32,
        )
        .map_err(|_| Status::BAD_REQUEST)?;
        let scope = match query.scope {
            Scope::Public => "public",
            Scope::Library => "library",
            Scope::Both => "both",
        };
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT * FROM fedis.status_search($1,$2,$3::jsonb,$4,$5,$6,$7,$8,$9)",
        )
        .bind(digest)
        .bind(scope)
        .bind(query.filters())
        .bind(p.limit)
        .bind(p.offset)
        .bind(req.account)
        .bind(req.min)
        .bind(req.max)
        .bind(denied)
        .fetch_all(&mut *tx)
        .await
        .map_err(|_| BUSY)?;
        for row in rows {
            statuses.push(serde_json::from_str::<Value>(&row).map_err(|_| BUSY)?);
        }
    }
    tx.commit().await.map_err(|_| BUSY)?;
    Ok(json!({"collections":[],"accounts":accounts,"statuses":statuses,"hashtags":hashtags}))
}

pub(crate) fn route(
    executor: Arc<Executor>,
    federation: Option<Arc<Service>>,
) -> MethodRouter<Instance> {
    get(
        move |State(instance): State<Instance>, headers: HeaderMap, RawQuery(raw): RawQuery| {
            let executor = executor.clone();
            let federation = federation.clone();
            async move {
                let digest = if headers.contains_key(header::AUTHORIZATION) {
                    Some(
                        Sha256::digest(
                            bearer(&headers).ok_or_else(|| error(Status::UNAUTHORIZED))?,
                        )
                        .to_vec(),
                    )
                } else {
                    None
                };
                let mut req = Request::parse(raw.as_deref().unwrap_or_default())
                    .ok_or_else(|| error(Status::BAD_REQUEST))?;
                req.page.recognize(&instance.domain);
                let _slot = executor.slots.try_acquire().map_err(|_| error(BUSY))?;
                let denied = if let Some(service) = &federation {
                    service
                        .transport
                        .policy
                        .try_read()
                        .map_err(|_| error(BUSY))?
                        .search_denials()
                } else {
                    vec![]
                };
                let mut rows = tokio::time::timeout(
                    Duration::from_secs(2),
                    local(&instance, &req, digest.as_deref(), &denied),
                )
                .await
                .map_err(|_| error(BUSY))?
                .map_err(error)?;
                let p = &req.page;
                let named = p.resolve
                    && p.offset == 0
                    && (req.wants("accounts") || req.wants("statuses"))
                    && resolution::candidate(&p.term, &instance.domain);
                let nothing =
                    || json!({"collections":[],"accounts":[],"statuses":[],"hashtags":[]});
                if p.resolve
                    && ["https://", "http://"]
                        .iter()
                        .any(|s| p.term.starts_with(s))
                {
                    // As in the reference, whoever only mentions an address is no
                    // answer to the question what it names.
                    rows = nothing();
                }
                if named && let (Some(service), Some(digest)) = (federation, digest) {
                    let signer = service
                        .load_signer(&format!("https://{}/actor", instance.domain))
                        .await
                        .map_err(|_| error(BUSY))?;
                    let resolver = Resolver {
                        transport: &service.transport,
                        signer: &signer,
                        executor: &executor,
                    };
                    let hit = resolver
                        .fetch_profile(&digest, &p.term, false, p.following, &instance, &service)
                        .await
                        .map_err(|_| error(BUSY))?;
                    rows = nothing();
                    if let Some(hit) = hit {
                        if req.wants("accounts") && hit.get("account").is_some() {
                            rows["accounts"] = json!([hit["account"]]);
                        }
                        if req.wants("statuses") && req.accepts(&hit["status"]) {
                            rows["statuses"] = json!([hit["status"]]);
                        }
                    }
                }
                crate::tracking::filter(&mut rows);
                if let Some(accounts) = rows["accounts"].as_array_mut() {
                    crate::profiles::decorate(&instance, accounts).await;
                }
                Ok::<Response, Response>(
                    ([(header::CACHE_CONTROL, "no-store")], Json(rows)).into_response(),
                )
            }
        },
    )
}

#[test]
fn id_filters_use_publication_milliseconds() {
    let request = Request::parse("q=term&account_id=9&min_id=65537&max_id=196609").unwrap();
    // Late imports carry an older publication millisecond regardless of suffix.
    for (id, visible) in [
        (65535, false),
        (65538, false),
        (131072, true),
        (196608, false),
    ] {
        assert_eq!(
            request.accepts(&json!({"id":id.to_string(),"account":{"id":"9"}})),
            visible
        );
    }
    assert!(!request.accepts(&json!({"id":"131072","account":{"id":"8"}})));
}
