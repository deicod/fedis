use crate::{
    Instance,
    database::{self, applications},
    registration,
};
use axum::{
    Json,
    body::Bytes,
    extract::{State, rejection::BytesRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::Duration;

struct Grant {
    id: String,
    secret: String,
    scopes: Vec<String>,
}

const INVALID: &str = "invalid_request";
const CLIENT: &str = "invalid_client";
const SCOPE: &str = "invalid_scope";
const SERVER: &str = "server_error";

fn parse(headers: &HeaderMap, body: &[u8]) -> Result<Grant, &'static str> {
    let mut media = headers.get_all(header::CONTENT_TYPE).iter();
    let content_type = media.next().and_then(|v| v.to_str().ok()).ok_or(INVALID)?;
    if media.next().is_some()
        || !content_type
            .split(';')
            .next()
            .unwrap()
            .trim()
            .eq_ignore_ascii_case("application/x-www-form-urlencoded")
    {
        return Err(INVALID);
    }
    let mut grant = None;
    let mut id = None;
    let mut secret = None;
    let mut scope = None;
    for (name, value) in url::form_urlencoded::parse(body) {
        let field = match name.as_ref() {
            "client_id" => &mut id,
            "client_secret" => &mut secret,
            "grant_type" => &mut grant,
            "scope" => &mut scope,
            _ => continue,
        };
        if field.replace(value.into_owned()).is_some() {
            return Err(INVALID);
        }
    }
    if grant.as_deref().ok_or(INVALID)? != "client_credentials" {
        return Err("unsupported_grant_type");
    }
    let mut auth = headers.get_all(header::AUTHORIZATION).iter();
    let (id, secret) = if let Some(value) = auth.next() {
        if id.is_some() || secret.is_some() || auth.next().is_some() {
            return Err(INVALID);
        }
        let (scheme, data) = value
            .to_str()
            .ok()
            .and_then(|v| v.split_once(' '))
            .ok_or(CLIENT)?;
        if !scheme.eq_ignore_ascii_case("Basic") {
            return Err(CLIENT);
        }
        let data = STANDARD
            .decode(data.trim_start_matches(' '))
            .map_err(|_| CLIENT)?;
        let (id, secret) = std::str::from_utf8(&data)
            .ok()
            .and_then(|v| v.split_once(':'))
            .ok_or(CLIENT)?;
        // Both generated credentials are hexadecimal. A form '+' cannot match.
        let decode = |s: &str| {
            percent_encoding::percent_decode_str(s)
                .decode_utf8_lossy()
                .into_owned()
        };
        (decode(id), decode(secret))
    } else {
        (id.ok_or(CLIENT)?, secret.ok_or(CLIENT)?)
    };
    if [&id, &secret]
        .iter()
        .any(|s| s.len() != 64 || !s.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return Err(CLIENT);
    }
    let scopes = registration::scopes(scope.as_deref().unwrap_or("read")).ok_or(SCOPE)?;
    Ok(Grant { id, secret, scopes })
}

async fn exchange(instance: Instance, grant: Grant) -> Result<Value, &'static str> {
    let mut conn = instance.pool.acquire().await.map_err(|_| SERVER)?;
    database::check_session(&mut conn, &instance.domain)
        .await
        .map_err(|_| SERVER)?;
    if !applications::verify_secret(&mut conn, &grant.id, &grant.secret)
        .await
        .map_err(|_| SERVER)?
    {
        return Err(CLIENT);
    }
    let bearer = applications::random_value().map_err(|_| SERVER)?;
    let issued: Option<i64> = sqlx::query_scalar("SELECT fedis.issue_app_token($1, $2, $3)")
        .bind(grant.id)
        .bind(&grant.scopes)
        .bind(Sha256::digest(bearer.as_bytes()).as_slice())
        .fetch_one(&mut *conn)
        .await
        .map_err(|_| SERVER)?;
    let created_at = issued.ok_or(CLIENT)?;
    if created_at == -1 {
        return Err(SCOPE);
    }
    Ok(
        json!({"access_token":bearer, "token_type":"Bearer", "scope":grant.scopes.join(" "), "created_at":created_at}),
    )
}

pub(super) async fn issue(
    State(instance): State<Instance>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let result = async {
        let grant = parse(&headers, &body.map_err(|_| INVALID)?)?;
        tokio::time::timeout(Duration::from_secs(3), exchange(instance, grant))
            .await
            .map_err(|_| SERVER)?
    }
    .await;
    let mut response = match result {
        Ok(value) => Json(value).into_response(),
        Err(code) => {
            let status = match code {
                CLIENT => StatusCode::UNAUTHORIZED,
                SERVER => StatusCode::SERVICE_UNAVAILABLE,
                _ => StatusCode::BAD_REQUEST,
            };
            let mut response = (status, Json(json!({"error":code}))).into_response();
            if code == CLIENT {
                response.headers_mut().insert(
                    header::WWW_AUTHENTICATE,
                    header::HeaderValue::from_static("Basic realm=\"oauth\""),
                );
            }
            response
        }
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
        .headers_mut()
        .insert(header::PRAGMA, header::HeaderValue::from_static("no-cache"));
    response
}
