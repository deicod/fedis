use crate::{Instance, database::applications::random_value, registration, session};
use axum::{
    Json,
    extract::{RawQuery, State},
    http::{HeaderMap, StatusCode, header::*},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::json;
use std::{collections::HashMap, time::Instant};

const INVALID: &str = "invalid_request";
const SCOPE: &str = "invalid_scope";
const SERVER: &str = "server_error";

struct Request {
    client: String,
    callback: String,
    scopes: Vec<String>,
    state: Option<String>,
    challenge: Option<Vec<u8>>,
    login: bool,
}

fn parse(query: &str) -> Result<Request, &'static str> {
    if query.len() > 16384 {
        return Err(INVALID);
    }
    // Never use lossy UTF-8 conversion for callback comparison or opaque state.
    let decode = |raw: &str| {
        if raw.match_indices('%').any(|(i, _)| {
            !matches!(raw.as_bytes().get(i+1..i+3), Some([a,b]) if a.is_ascii_hexdigit() && b.is_ascii_hexdigit())
        }) {
            return Err(INVALID);
        }
        let bytes = percent_encoding::percent_decode_str(&raw.replace('+', " ")).collect();
        String::from_utf8(bytes)
            .ok()
            .filter(|s| !s.contains('\0'))
            .ok_or(INVALID)
    };
    let mut fields = HashMap::new();
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if fields.insert(decode(key)?, decode(value)?).is_some() {
            return Err(INVALID);
        }
    }
    let get = |key: &str| fields.get(key).map(String::as_str);
    if get("response_type") != Some("code")
        || fields.contains_key("invite_code")
        || !matches!(get("prompt"), None | Some("login"))
    {
        return Err(INVALID);
    }
    let force = match get("force_login") {
        None | Some("false" | "0") => false,
        Some("true" | "1") => true,
        _ => return Err(INVALID),
    };
    let challenge = match (get("code_challenge_method"), get("code_challenge")) {
        (None, None) => None, // database checks current confidential enrollment
        (Some("S256"), Some(value)) if value.len() == 43 => {
            Some(URL_SAFE_NO_PAD.decode(value).map_err(|_| INVALID)?)
        }
        _ => return Err(INVALID),
    };
    Ok(Request {
        scopes: registration::scopes(get("scope").unwrap_or("read")).ok_or(SCOPE)?,
        login: force || get("prompt").is_some(),
        client: fields.remove("client_id").ok_or(INVALID)?,
        callback: fields.remove("redirect_uri").ok_or(INVALID)?,
        state: fields.remove("state"),
        challenge,
    })
}

async fn store(
    instance: &Instance,
    headers: &HeaderMap,
    query: &str,
) -> Result<Response, &'static str> {
    let request = parse(query)?;
    let previous = session::session_id(headers, &instance.domain).map_err(|_| INVALID)?;
    let new_session = previous.is_none();
    let browser = match previous {
        Some(id) => id,
        None => random_value().map_err(|_| SERVER)?,
    };
    let handle = random_value().map_err(|_| SERVER)?;
    let mut tx = instance.pool.begin().await.map_err(|_| SERVER)?;
    let result: String =
        sqlx::query_scalar("SELECT fedis.begin_authorization($1,$2,$3,$4,$5,$6,$7,$8,$9)")
            .bind(session::digest(&handle))
            .bind(session::digest(&browser))
            .bind(new_session)
            .bind(request.client)
            .bind(request.callback)
            .bind(request.scopes)
            .bind(request.state)
            .bind(request.challenge)
            .bind(request.login)
            .fetch_one(&mut *tx)
            .await
            .map_err(|_| SERVER)?;
    match result.as_str() {
        "ok" => (),
        INVALID => return Err(INVALID),
        SCOPE => return Err(SCOPE),
        "expired" => return Ok(session::clear(StatusCode::FORBIDDEN)),
        "limit" => return Err("temporarily_unavailable"),
        _ => return Err(SERVER),
    }
    let mut response = Json(json!({"interaction":handle})).into_response();
    if new_session {
        if !instance.sessions.admit(Instant::now()) {
            return Err("temporarily_unavailable");
        }
        response
            .headers_mut()
            .insert(SET_COOKIE, session::cookie(&browser).parse().unwrap());
    }
    tx.commit().await.map_err(|_| SERVER)?;
    Ok(response)
}

pub(super) async fn begin(
    State(instance): State<Instance>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let mut response = store(&instance, &headers, query.as_deref().unwrap_or_default())
        .await
        .unwrap_or_else(|error| {
            let status = match error {
                SERVER => StatusCode::SERVICE_UNAVAILABLE,
                "temporarily_unavailable" => StatusCode::TOO_MANY_REQUESTS,
                _ => StatusCode::BAD_REQUEST,
            };
            (status, Json(json!({"error":error}))).into_response()
        });
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
        .headers_mut()
        .insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    response
}
