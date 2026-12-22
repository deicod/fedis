use super::*;
use sqlx::{PgConnection, PgPool, Postgres, pool::PoolConnection};
use std::time::SystemTime;
use tokio::time::{Instant, timeout_at};

type Lease = (i64, i64, i64);
type Target = (String, String, String, String, Option<String>);

async fn connect(pool: &PgPool, domain: &str) -> Result<PoolConnection<Postgres>, sqlx::Error> {
    let mut db = pool.acquire().await?;
    crate::database::check_session(&mut db, domain)
        .await
        .map_err(|e| sqlx::Error::Protocol(e.into()))?;
    Ok(db)
}

async fn target(
    db: &mut PgConnection,
    (job, token, item): Lease,
) -> Result<Option<(Target, i64)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT * FROM fedis.delivery_target($1,$2,$3)
        WHERE fedis.permit_origins(actor,inbox,'federation')",
    )
    .bind(job)
    .bind(token)
    .bind(item)
    .fetch_optional(db)
    .await
    .map(|row| {
        row.map(|(author, actor, inbox, id, payload, ms)| ((author, actor, inbox, id, payload), ms))
    })
}

/// Claim and process one origin. None indicates no claim, false indicates a lost lease.
pub async fn deliver_one(
    pool: &PgPool,
    domain: &str,
    transport: &Transport,
    key: &[u8; 32],
) -> Result<Option<bool>, sqlx::Error> {
    let mut db = connect(pool, domain).await?;
    let Some(lease): Option<Lease> = sqlx::query_as("SELECT * FROM fedis.claim_deliveries(1)")
        .fetch_optional(&mut *db)
        .await?
    else {
        return Ok(None);
    };
    let start = Instant::now();
    let route = target(&mut db, lease).await?;
    drop(db);
    let (result, delay) = if let Some((route, ms)) = route {
        // Anchor before the SQL statement, so round trips and signing also
        // consume lease time. Leave a margin for completion.
        let deadline = start + Duration::from_millis(ms.saturating_sub(250).max(0) as u64);
        outcome(
            timeout_at(
                deadline,
                send(pool, domain, transport, key, lease, route, deadline),
            )
            .await
            .unwrap_or(Err(Error::Timeout)),
        )
    } else {
        ("permanent", 0)
    };
    let mut db = connect(pool, domain).await?;
    sqlx::query_scalar("SELECT fedis.finish_delivery($1,$2,$3,$4)")
        .bind(lease.0)
        .bind(lease.1)
        .bind(result)
        .bind(delay)
        .fetch_optional(&mut *db)
        .await
}

async fn send(
    pool: &PgPool,
    domain: &str,
    transport: &Transport,
    key: &[u8; 32],
    lease: Lease,
    route: Target,
    deadline: Instant,
) -> Result<Response<Bytes>, Error> {
    let (author, actor, inbox, id, payload) = &route;
    let actor = Url::parse(actor).map_err(|_| Error::Denied)?;
    let url = Url::parse(inbox).map_err(|_| Error::Denied)?;
    if url.as_str() != inbox || url.fragment().is_some() {
        return Err(Error::Denied);
    }
    let mut doc: serde_json::Value =
        serde_json::from_str(payload.as_deref().ok_or(Error::InvalidRequest)?)
            .map_err(|_| Error::InvalidRequest)?;
    if doc["id"].as_str() != Some(id)
        || doc["actor"].as_str() != Some(author)
        || !matches!(
            doc["type"].as_str(),
            Some(
                "Create"
                    | "Update"
                    | "Delete"
                    | "Flag"
                    | "Follow"
                    | "Like"
                    | "QuoteRequest"
                    | "Announce"
                    | "Undo"
                    | "Accept"
                    | "Reject"
            )
        )
    {
        return Err(Error::InvalidRequest);
    }
    let actor_update = doc["type"] == "Update"
        && doc["object"]["type"] == "Person"
        && doc["object"]["id"] == doc["actor"];
    let mut db = connect(pool, domain).await.map_err(|_| Error::Busy)?;
    let signer = Signer::for_delivery(&mut db, author, key, actor_update.then_some(lease))
        .await
        .map_err(|_| Error::Signing)?
        .ok_or(Error::Denied)?;
    drop(db);
    if actor_update {
        doc["object"]["publicKey"] = signer.public_key(author);
    }
    let body = wire_payload(doc).map_err(|_| Error::InvalidRequest)?.into();
    // Recheck after DNS, signing and TLS, including on signature negotiation.
    transport
        .for_instance(pool)
        .send_checked(
            &actor,
            Operation::Federation,
            &url,
            Request::Post { signer, body },
            || async {
                let mut db = connect(pool, domain).await.map_err(|_| Error::Busy)?;
                let (current, _) = target(&mut db, lease)
                    .await
                    .map_err(|_| Error::Busy)?
                    .ok_or(Error::Denied)?;
                if Instant::now() >= deadline {
                    return Err(Error::Timeout);
                }
                // Another recipient may now represent this shared endpoint.
                if current != route {
                    return Err(Error::Busy);
                }
                Ok(())
            },
        )
        .await
}

fn outcome(response: Result<Response<Bytes>, Error>) -> (&'static str, i32) {
    let response = match response {
        Ok(response) => response,
        Err(Error::Denied | Error::InvalidRequest | Error::Redirect) => return ("permanent", 0),
        Err(Error::Resolution | Error::Connection | Error::Tls | Error::Timeout | Error::Http) => {
            return ("connection", 0);
        }
        Err(_) => return ("temporary", 0),
    };
    let result = match response.status().as_u16() {
        200..=299 => return ("sent", 0),
        429 => "limited",
        408 | 425 | 500..=599 => "temporary",
        _ => return ("permanent", 0),
    };
    (result, retry_after(response.headers()))
}

pub(crate) fn retry_after(headers: &axum::http::HeaderMap) -> i32 {
    headers
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
                Some(s.parse::<i32>().unwrap_or(i32::MAX))
            } else {
                let duration = httpdate::parse_http_date(s)
                    .ok()?
                    .duration_since(SystemTime::now())
                    .ok()?;
                Some(i32::try_from(duration.as_secs() + 1).unwrap_or(i32::MAX))
            }
        })
        .unwrap_or_default()
}

#[test]
fn retry_classification() {
    let reply = |code, delay: &str| {
        outcome(Ok(Response::builder()
            .status(code)
            .header(header::RETRY_AFTER, delay)
            .body(Bytes::new())
            .unwrap()))
    };
    assert_eq!(reply(202, "60"), ("sent", 0));
    assert_eq!(reply(429, "60"), ("limited", 60));
    assert_eq!(reply(503, "90"), ("temporary", 90));
    assert_eq!(reply(500, "invalid"), ("temporary", 0));
    assert_eq!(reply(410, "60"), ("permanent", 0));
    assert_eq!(outcome(Err(Error::Connection)), ("connection", 0));
}
