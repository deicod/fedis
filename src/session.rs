//! Browser session storage. Only the authentication layer may assert a completed login.
use crate::{Instance, access, browser};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header::*},
    response::{Html, IntoResponse, Response},
};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use std::time::Instant;
use subtle::ConstantTimeEq;

pub(super) const NAME: &str = "__Host-fedis";
const FLAGS: &str = "Path=/; Secure; HttpOnly; SameSite=Lax";
const DENIED: StatusCode = StatusCode::FORBIDDEN;
const UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

pub enum Authentication {
    VerifiedPasskey,
    PasswordAndTotp,
    PasswordAndSecurityKey,
}

fn generate() -> Result<String, StatusCode> {
    let mut secret = [0; 32];
    getrandom::fill(&mut secret).map_err(|_| UNAVAILABLE)?;
    Ok(hex::encode(secret))
}

pub(super) fn digest(id: &str) -> Vec<u8> {
    Sha256::digest(id.as_bytes()).to_vec()
}

// Domain separation keeps the form value distinct from the database lookup key.
pub(super) fn csrf(id: &str) -> String {
    hex::encode(Sha256::digest(format!("csrf:{id}")))
}

pub fn cookie(id: &str) -> String {
    format!("{NAME}={id}; {FLAGS}")
}

/// Call inside the transaction consuming the verified challenge. Send the
/// replacement cookie only after commit. None means the old session is invalid.
pub async fn authenticate(
    connection: &mut PgConnection,
    previous: &str,
    user: i64,
    method: Authentication,
) -> Result<Option<String>, StatusCode> {
    let next = generate()?;
    let rotated = sqlx::query_scalar::<_, bool>("SELECT fresh FROM fedis.use_session($1,$2,$3,$4)")
        .bind(digest(previous))
        .bind(digest(&next))
        .bind(user)
        .bind(match method {
            Authentication::VerifiedPasskey => "passkey",
            Authentication::PasswordAndTotp => "password_totp",
            Authentication::PasswordAndSecurityKey => "password_key",
        })
        .fetch_optional(connection)
        .await
        .map_err(|_| UNAVAILABLE)?;
    Ok(rotated.map(|_| next))
}

/// Check in the same transaction as the protected operation to hold the
/// session and active user locks. Anonymous sessions have no user or freshness.
pub async fn current(
    connection: &mut PgConnection,
    id: &str,
) -> Result<(Option<i64>, bool), StatusCode> {
    sqlx::query_as("SELECT owner_id, fresh FROM fedis.use_session($1)")
        .bind(digest(id))
        .fetch_optional(connection)
        .await
        .map_err(|_| UNAVAILABLE)?
        .ok_or(DENIED)
}

pub(super) fn single(headers: &HeaderMap, key: HeaderName) -> Result<&str, StatusCode> {
    let mut values = headers.get_all(key).iter();
    let value = values.next().ok_or(DENIED)?;
    if values.next().is_some() {
        return Err(DENIED);
    }
    value.to_str().map_err(|_| DENIED)
}

pub(super) fn session_id(headers: &HeaderMap, domain: &str) -> Result<Option<String>, StatusCode> {
    secret_cookie(headers, domain, NAME)
}

pub(super) fn secret_cookie(
    headers: &HeaderMap,
    domain: &str,
    wanted: &str,
) -> Result<Option<String>, StatusCode> {
    if single(headers, HOST)? != domain {
        return Err(DENIED);
    }
    let mut found = None;
    for line in headers.get_all(COOKIE) {
        for pair in line.to_str().map_err(|_| DENIED)?.split(';') {
            if let Some((name, value)) = pair.trim().split_once('=')
                && name == wanted
            {
                if found.is_some()
                    || value.len() != 64
                    || !value.bytes().all(|c| c.is_ascii_hexdigit())
                {
                    return Err(DENIED);
                }
                found = Some(value.to_owned());
            }
        }
    }
    Ok(found)
}

pub(super) async fn show(
    State(instance): State<Instance>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    if headers.contains_key("sec-fetch-site")
        && !matches!(
            single(&headers, HeaderName::from_static("sec-fetch-site"))?,
            "same-origin" | "none"
        )
    {
        return Err(DENIED);
    }
    let previous = session_id(&headers, &instance.domain)?;
    let mut response_headers = HeaderMap::new();
    response_headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response_headers.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'; form-action 'self'"),
    );
    let (id, label) = if let Some(id) = previous {
        let mut connection = instance.pool.acquire().await.map_err(|_| UNAVAILABLE)?;
        match current(&mut connection, &id).await {
            Ok((Some(_), _)) => (id, "Signed in"),
            Ok((None, _)) => (id, "Signed out"),
            Err(DENIED) => return Ok(clear(DENIED)),
            Err(error) => return Err(error),
        }
    } else {
        if !instance.sessions.admit(Instant::now()) {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        let id = generate()?;
        sqlx::query("SELECT fedis.start_session($1,$2)")
            .bind(digest(&id))
            .bind(access::browser_name(&headers))
            .execute(&instance.pool)
            .await
            .map_err(|_| UNAVAILABLE)?;
        response_headers.insert(SET_COOKIE, cookie(&id).parse().unwrap());
        (id, "Signed out")
    };
    Ok((response_headers, Html(format!(
        r#"<p>{label}</p><form method="post" action="/logout"><input type="hidden" name="csrf" value="{}"><button>End session</button></form>"#, csrf(&id)
    ))).into_response())
}

pub(super) fn clear(status: StatusCode) -> Response {
    (
        status,
        [
            (SET_COOKIE, format!("{NAME}=; {FLAGS}; Max-Age=0")),
            (CACHE_CONTROL, "no-store".to_string()),
        ],
    )
        .into_response()
}

pub(super) fn protected(
    headers: &HeaderMap,
    domain: &str,
    token: &str,
) -> Result<String, StatusCode> {
    let id = session_id(headers, domain)?.ok_or(DENIED)?;
    own_origin(headers, domain)?;
    if !bool::from(csrf(&id).as_bytes().ct_eq(token.as_bytes())) {
        return Err(DENIED);
    }
    Ok(id)
}

pub(super) fn own_origin(headers: &HeaderMap, domain: &str) -> Result<(), StatusCode> {
    if single(headers, ORIGIN)? != format!("https://{domain}") {
        return Err(DENIED);
    }
    Ok(())
}

pub(super) async fn logout(
    State(instance): State<Instance>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    if single(&headers, CONTENT_TYPE)? != "application/x-www-form-urlencoded" {
        return Err(DENIED);
    }
    let mut fields = url::form_urlencoded::parse(&body);
    let Some((name, token)) = fields.next() else {
        return Err(DENIED);
    };
    if name != "csrf" || fields.next().is_some() {
        return Err(DENIED);
    }
    let id = protected(&headers, &instance.domain, &token)?;
    let web = browser::grant(&headers, &instance.domain)?;
    let ended = browser::sign_out(&instance.pool, Some(&id), web.as_deref()).await?;
    let mut response = clear(if ended {
        StatusCode::NO_CONTENT
    } else {
        DENIED
    });
    browser::clear(&mut response);
    Ok(response)
}

pub(super) fn json_post<T: serde::de::DeserializeOwned>(
    headers: &HeaderMap,
    domain: &str,
    body: &[u8],
) -> Result<(String, T), StatusCode> {
    if single(headers, CONTENT_TYPE)? != "application/json" {
        return Err(DENIED);
    }
    let id = protected(
        headers,
        domain,
        single(headers, HeaderName::from_static("x-csrf-token"))?,
    )?;
    Ok((id, serde_json::from_slice(body).map_err(|_| DENIED)?))
}
