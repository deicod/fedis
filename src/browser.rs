//! Keep a browser signed in. Its page holds a short-lived bearer in memory and
//! this cookie obtains the next one. The cookie never counts as a login.
use crate::{
    Instance, access,
    database::{self, applications, permissions},
    session::{digest, own_origin, protected, secret_cookie, single},
};
use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header::*},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Connection, PgPool};
use std::{collections::HashMap, time::Duration};

const NAME: &str = "__Host-fedis-web";
const FLAGS: &str = "Path=/; Secure; HttpOnly; SameSite=Strict";
// Browsers cap cookies at 400 days. Fedis ends the grant earlier when unused.
const MAX_AGE: u32 = 400 * 24 * 60 * 60;
const DENIED: StatusCode = StatusCode::FORBIDDEN;
const UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

// Empty struct variants also reject unknown fields. Unit variants would not.
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Remember {},
    Open { membership: Option<String> },
    Elevate { membership: String },
    Forget {},
}

pub(super) fn grant(headers: &HeaderMap, domain: &str) -> Result<Option<String>, StatusCode> {
    secret_cookie(headers, domain, NAME)
}

pub(super) fn clear(response: &mut Response) {
    response.headers_mut().append(
        SET_COOKIE,
        format!("{NAME}=; {FLAGS}; Max-Age=0").parse().unwrap(),
    );
}

/// End the session and the grant of this browser. True if the session was live.
pub(super) async fn sign_out(
    pool: &PgPool,
    session: Option<&str>,
    web: Option<&str>,
) -> Result<bool, StatusCode> {
    sqlx::query_scalar("SELECT fedis.sign_out($1,$2)")
        .bind(session.map(digest))
        .bind(web.map(digest))
        .fetch_one(pool)
        .await
        .map_err(|_| UNAVAILABLE)
}

pub(super) async fn handle(
    State(instance): State<Instance>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    own_origin(&headers, &instance.domain)?;
    if single(&headers, CONTENT_TYPE)? != "application/json" {
        return Err(DENIED);
    }
    let web = grant(&headers, &instance.domain)?;
    let work = async {
        match serde_json::from_slice(&body).map_err(|_| DENIED)? {
            Request::Remember {} => {
                let csrf = single(&headers, HeaderName::from_static("x-csrf-token"))?;
                let session = protected(&headers, &instance.domain, csrf)?;
                remember(
                    &instance,
                    &session,
                    web.as_deref(),
                    access::browser_name(&headers),
                )
                .await
            }
            Request::Open { membership } => {
                let member = membership.map(|id| id.parse()).transpose();
                let name = access::browser_name(&headers);
                open(&instance, web.as_deref(), member.map_err(|_| DENIED)?, name).await
            }
            Request::Elevate { membership } => {
                let csrf = single(&headers, HeaderName::from_static("x-csrf-token"))?;
                let session = protected(&headers, &instance.domain, csrf)?;
                elevate(&instance, &session, membership.parse().map_err(|_| DENIED)?).await
            }
            Request::Forget {} => {
                let session = secret_cookie(&headers, &instance.domain, crate::session::NAME)?;
                if session.is_some() || web.is_some() {
                    sign_out(&instance.pool, session.as_deref(), web.as_deref()).await?;
                }
                let mut response = crate::session::clear(StatusCode::NO_CONTENT);
                clear(&mut response);
                Ok(response)
            }
        }
    };
    let mut response = tokio::time::timeout(Duration::from_secs(3), work)
        .await
        .map_err(|_| UNAVAILABLE)??;
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

async fn remember(
    instance: &Instance,
    session: &str,
    previous: Option<&str>,
    name: Option<String>,
) -> Result<Response, StatusCode> {
    let secret = applications::random_value().map_err(|_| UNAVAILABLE)?;
    let remembered: bool = sqlx::query_scalar("SELECT fedis.remember_browser($1,$2,$3,$4)")
        .bind(digest(session))
        .bind(previous.map(digest))
        .bind(digest(&secret))
        .bind(name)
        .fetch_one(&instance.pool)
        .await
        .map_err(|_| UNAVAILABLE)?;
    if !remembered {
        return Err(DENIED);
    }
    let cookie = format!("{NAME}={secret}; {FLAGS}; Max-Age={MAX_AGE}");
    Ok((StatusCode::NO_CONTENT, [(SET_COOKIE, cookie)]).into_response())
}

async fn open(
    instance: &Instance,
    web: Option<&str>,
    membership: Option<i64>,
    name: Option<String>,
) -> Result<Response, StatusCode> {
    // A visitor costs neither a query nor a row.
    let Some(web) = web else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let bearer = applications::random_value().map_err(|_| UNAVAILABLE)?;
    let mut connection = instance.pool.acquire().await.map_err(|_| UNAVAILABLE)?;
    database::check_session(&mut connection, &instance.domain)
        .await
        .map_err(|_| UNAVAILABLE)?;
    // The transaction holds the grant, membership and profile until the
    // answer is complete. Any revocation then finds the committed bearer.
    let mut tx = connection.begin().await.map_err(|_| UNAVAILABLE)?;
    let opened: Option<(i64, Option<i64>, Option<i32>)> =
        sqlx::query_as("SELECT person, member, seconds FROM fedis.open_browser($1,$2,$3)")
            .bind(digest(web))
            .bind(membership)
            .bind(digest(&bearer))
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| UNAVAILABLE)?;
    let Some((person, member, seconds)) = opened else {
        tx.commit().await.map_err(|_| UNAVAILABLE)?;
        let mut response = DENIED.into_response();
        clear(&mut response);
        return Ok(response);
    };
    if membership.is_some() && member.is_none() {
        return Err(StatusCode::NOT_FOUND);
    }
    sqlx::query("SELECT fedis.name_browser($1,$2)")
        .bind(digest(web))
        .bind(name)
        .execute(&mut *tx)
        .await
        .map_err(|_| UNAVAILABLE)?;
    let mut answer = json!({"profiles": profiles(&mut tx, person, member).await?});
    if let (Some(member), Some(seconds)) = (member, seconds) {
        let (scopes, account): (Vec<String>, String) =
            sqlx::query_as("SELECT scopes, details FROM fedis.verify_account($1)")
                .bind(digest(&bearer))
                .fetch_one(&mut *tx)
                .await
                .map_err(|_| UNAVAILABLE)?;
        answer["account"] = serde_json::from_str(&account).map_err(|_| UNAVAILABLE)?;
        answer["membership"] = json!(member.to_string());
        answer["access_token"] = json!(bearer);
        answer["token_type"] = json!("Bearer");
        answer["scope"] = json!(scopes.join(" "));
        answer["expires_in"] = json!(seconds);
    }
    tx.commit().await.map_err(|_| UNAVAILABLE)?;
    Ok(Json(answer).into_response())
}

/// Issue a bearer for staff work. It belongs to the login and not to the grant,
/// so nothing but another login can follow it.
async fn elevate(
    instance: &Instance,
    session: &str,
    membership: i64,
) -> Result<Response, StatusCode> {
    let bearer = applications::random_value().map_err(|_| UNAVAILABLE)?;
    let mut connection = instance.pool.acquire().await.map_err(|_| UNAVAILABLE)?;
    database::check_session(&mut connection, &instance.domain)
        .await
        .map_err(|_| UNAVAILABLE)?;
    let (scopes, seconds): (Vec<String>, i32) =
        sqlx::query_as("SELECT granted, seconds FROM fedis.elevate_browser($1,$2,$3)")
            .bind(digest(session))
            .bind(membership)
            .bind(digest(&bearer))
            .fetch_optional(&mut *connection)
            .await
            .map_err(|_| UNAVAILABLE)?
            .ok_or(DENIED)?;
    Ok(Json(json!({
        "access_token": bearer,
        "token_type": "Bearer",
        "scope": scopes.join(" "),
        "expires_in": seconds,
        "membership": membership.to_string(),
    }))
    .into_response())
}

async fn profiles(
    connection: &mut sqlx::PgConnection,
    person: i64,
    acting: Option<i64>,
) -> Result<Vec<Value>, StatusCode> {
    let rows: Vec<(i64, String, String, String)> = sqlx::query_as(
        "SELECT membership_id, account, role, exceptions FROM fedis.member_profiles($1,$2)",
    )
    .bind(person)
    .bind(acting)
    .fetch_all(connection)
    .await
    .map_err(|_| UNAVAILABLE)?;
    rows.into_iter()
        .map(|(membership, account, role, exceptions)| {
            let account: Value = serde_json::from_str(&account).map_err(|_| UNAVAILABLE)?;
            let exceptions: HashMap<String, bool> =
                serde_json::from_str(&exceptions).map_err(|_| UNAVAILABLE)?;
            Ok(json!({
                "membership": membership.to_string(),
                "account": account,
                "permissions": permissions::effective(&role, &exceptions),
                "role": role,
            }))
        })
        .collect()
}
