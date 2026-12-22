//! Lost-factor proofs. Redemption never authenticates the browser.
use crate::{
    Instance, database::applications::random_value, mail::Mail, passkey::Attempts, session,
};
use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;

const DENIED: StatusCode = StatusCode::FORBIDDEN;
const BUSY: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

#[derive(Clone, Default)]
pub(super) struct Service {
    pub(super) mail: Mail,
    codes: Attempts,
    links: Attempts,
    attempts: Attempts,
    pub(super) appeals: Attempts,
}

impl Service {
    pub(super) fn new(mail: Mail) -> Self {
        Self {
            mail,
            ..Default::default()
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Codes {},
    Link {
        email: String,
    },
    Redeem {
        email: String,
        link: String,
        code: String,
    },
}

fn login(email: String) -> Result<String, StatusCode> {
    if email.is_empty() || email.len() > 254 || !email.is_ascii() || email.contains('\0') {
        return Err(DENIED);
    }
    Ok(email.to_ascii_lowercase())
}

pub(super) async fn handle(
    State(instance): State<Instance>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    let (id, request) = session::json_post::<Request>(&headers, &instance.domain, &body)?;
    let limits = &instance.recovery;
    let digest = session::digest(&id);
    let pool = &instance.pool;
    let generate = || random_value().map_err(|_| BUSY);
    match request {
        Request::Codes {} => {
            // Rate-limit by the authenticated login. The write checks freshness
            // again under the same user lock as redemption and disablement.
            let mut db = pool.acquire().await.map_err(|_| BUSY)?;
            let (Some(person), true) = session::current(&mut db, &id).await? else {
                return Err(DENIED);
            };
            limits.codes.admit(&person.to_string())?;
            let codes = (0..10).map(|_| generate()).collect::<Result<Vec<_>, _>>()?;
            let hashes = codes.iter().map(|s| session::digest(s)).collect::<Vec<_>>();
            let issued: bool = sqlx::query_scalar("SELECT fedis.issue_codes($1,$2,$3)")
                .bind(digest)
                .bind(person)
                .bind(hashes)
                .fetch_one(&mut *db)
                .await
                .map_err(|_| DENIED)?;
            if !issued {
                return Err(DENIED);
            }
            Ok((
                [(header::CACHE_CONTROL, "no-store")],
                Json(json!({"codes": codes})),
            )
                .into_response())
        }
        Request::Link { email } => {
            let email = login(email)?;
            limits.links.admit(&email)?;
            let link = generate()?;
            let mut tx = pool.begin().await.map_err(|_| BUSY)?;
            let deliver: bool = sqlx::query_scalar("SELECT fedis.send_recovery($1,$2,$3)")
                .bind(&digest)
                .bind(&email)
                .bind(session::digest(&link))
                .fetch_one(&mut *tx)
                .await
                .map_err(|_| DENIED)?;
            limits
                .mail
                .commit(tx, "recover", email, link, Some(&digest), deliver)
                .await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        Request::Redeem { email, link, code } => {
            let email = login(email)?;
            limits.attempts.admit(&email)?;
            let next = generate()?;
            let accepted: bool = sqlx::query_scalar("SELECT fedis.redeem_recovery($1,$2,$3,$4,$5)")
                .bind(digest)
                .bind(session::digest(&next))
                .bind(email)
                .bind(session::digest(&link))
                .bind(session::digest(&code))
                .fetch_one(pool)
                .await
                .map_err(|_| DENIED)?;
            if !accepted {
                return Err(DENIED);
            }
            Ok((
                StatusCode::NO_CONTENT,
                [(header::SET_COOKIE, session::cookie(&next))],
            )
                .into_response())
        }
    }
}
