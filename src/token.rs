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

enum Endpoint {
    Issue,
    Revoke,
}

enum Action {
    Issue(Vec<String>),
    Exchange {
        code: String,
        callback: String,
        verifier: Option<String>,
    },
    Revoke(String),
}

struct Request {
    id: String,
    secret: String,
    action: Action,
}

const INVALID: &str = "invalid_request";
const CLIENT: &str = "invalid_client";
const SCOPE: &str = "invalid_scope";
const GRANT: &str = "invalid_grant";
const SERVER: &str = "server_error";

fn check_client(id: &str, secret: &str) -> Result<(), &'static str> {
    if [id, secret]
        .iter()
        .any(|s| s.len() != 64 || !s.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return Err(CLIENT);
    }
    Ok(())
}

// Only omission means no verifier. A JSON null must fail like any other non-string.
fn present_verifier<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<String>, D::Error> {
    serde::Deserialize::deserialize(input).map(Some)
}

fn parse_json(endpoint: Endpoint, body: &[u8]) -> Result<Request, &'static str> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Exchange {
        grant_type: String,
        client_id: String,
        client_secret: String,
        redirect_uri: String,
        code: String,
        #[serde(default, deserialize_with = "present_verifier")]
        code_verifier: Option<String>,
        // As with forms, only the approved code determines the granted scopes.
        #[serde(default, rename = "scope")]
        _scope: String,
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Revoke {
        client_id: String,
        client_secret: String,
        token: String,
    }
    // Serde also accepts positional arrays for structs.
    if !body.trim_ascii_start().starts_with(b"{") {
        return Err(INVALID);
    }
    let (id, secret, action) = match endpoint {
        Endpoint::Issue => {
            let input: Exchange = serde_json::from_slice(body).map_err(|_| INVALID)?;
            if input.grant_type != "authorization_code" || input.code.is_empty() {
                return Err(INVALID);
            }
            (
                input.client_id,
                input.client_secret,
                Action::Exchange {
                    code: input.code,
                    callback: input.redirect_uri,
                    verifier: input.code_verifier,
                },
            )
        }
        Endpoint::Revoke => {
            let input: Revoke = serde_json::from_slice(body).map_err(|_| INVALID)?;
            if input.token.is_empty() {
                return Err(INVALID);
            }
            (
                input.client_id,
                input.client_secret,
                Action::Revoke(input.token),
            )
        }
    };
    check_client(&id, &secret)?;
    Ok(Request { id, secret, action })
}

fn parse(endpoint: Endpoint, headers: &HeaderMap, body: &[u8]) -> Result<Request, &'static str> {
    let mut media = headers.get_all(header::CONTENT_TYPE).iter();
    let content_type = media.next().and_then(|v| v.to_str().ok()).ok_or(INVALID)?;
    if media.next().is_some() {
        return Err(INVALID);
    }
    let kind = content_type.split(';').next().unwrap().trim();
    if kind.eq_ignore_ascii_case("application/json") {
        if headers.contains_key(header::AUTHORIZATION) {
            return Err(INVALID);
        }
        return parse_json(endpoint, body);
    }
    if !kind.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        return Err(INVALID);
    }
    let mut grant = None;
    let mut id = None;
    let mut secret = None;
    let mut scope = None;
    let mut token = None;
    let mut code = None;
    let mut callback = None;
    let mut verifier = None;
    for (name, value) in url::form_urlencoded::parse(body) {
        let field = match name.as_ref() {
            "client_id" => &mut id,
            "client_secret" => &mut secret,
            "grant_type" => &mut grant,
            "code" => &mut code,
            "redirect_uri" => &mut callback,
            "code_verifier" => &mut verifier,
            "scope" => &mut scope,
            "token" if matches!(endpoint, Endpoint::Revoke) => &mut token,
            _ => continue,
        };
        if field.replace(value.into_owned()).is_some() {
            return Err(INVALID);
        }
    }
    if matches!(endpoint, Endpoint::Issue)
        && !matches!(
            grant.as_deref().ok_or(INVALID)?,
            "client_credentials" | "authorization_code"
        )
    {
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
    check_client(&id, &secret)?;
    let action = match endpoint {
        Endpoint::Issue if grant.as_deref() == Some("authorization_code") => Action::Exchange {
            code: code.ok_or(INVALID)?,
            callback: callback.ok_or(INVALID)?,
            verifier,
        },
        Endpoint::Issue => {
            Action::Issue(registration::scopes(scope.as_deref().unwrap_or("read")).ok_or(SCOPE)?)
        }
        Endpoint::Revoke => Action::Revoke(token.filter(|t| !t.is_empty()).ok_or(INVALID)?),
    };
    Ok(Request { id, secret, action })
}

async fn execute(instance: Instance, request: Request) -> Result<Value, &'static str> {
    let Request { id, secret, action } = request;
    let mut conn = instance.pool.acquire().await.map_err(|_| SERVER)?;
    database::check_session(&mut conn, &instance.domain)
        .await
        .map_err(|_| SERVER)?;
    if !applications::verify_secret(&mut conn, &id, &secret)
        .await
        .map_err(|_| SERVER)?
    {
        return Err(CLIENT);
    }
    let scopes = match action {
        Action::Exchange {
            code,
            callback,
            verifier,
        } => {
            let proof = verifier
                .map(|v| {
                    if !(43..=128).contains(&v.len())
                        || !v
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
                    {
                        return Err(GRANT);
                    }
                    Ok(Sha256::digest(v.as_bytes()).to_vec())
                })
                .transpose()?;
            let bearer = applications::random_value().map_err(|_| SERVER)?;
            // One autocommitted call, including revocation on verified replay.
            let (scopes, created_at): (Vec<String>, i64) =
                sqlx::query_as("SELECT approved, issued FROM fedis.exchange_code($1,$2,$3,$4,$5)")
                    .bind(id)
                    .bind(Sha256::digest(code.as_bytes()).as_slice())
                    .bind(callback)
                    .bind(proof)
                    .bind(Sha256::digest(bearer.as_bytes()).as_slice())
                    .fetch_all(&mut *conn)
                    .await
                    .map_err(|_| SERVER)?
                    .pop()
                    .ok_or(GRANT)?;
            return Ok(token_response(bearer, &scopes, created_at));
        }
        Action::Issue(scopes) => scopes,
        Action::Revoke(token) => {
            sqlx::query("SELECT fedis.revoke_app_token($1, $2)")
                .bind(id)
                .bind(Sha256::digest(token.as_bytes()).as_slice())
                .execute(&mut *conn)
                .await
                .map_err(|_| SERVER)?;
            return Ok(json!({}));
        }
    };
    let bearer = applications::random_value().map_err(|_| SERVER)?;
    let issued: Option<i64> = sqlx::query_scalar("SELECT fedis.issue_app_token($1, $2, $3)")
        .bind(id)
        .bind(&scopes)
        .bind(Sha256::digest(bearer.as_bytes()).as_slice())
        .fetch_one(&mut *conn)
        .await
        .map_err(|_| SERVER)?;
    let created_at = issued.ok_or(CLIENT)?;
    if created_at == -1 {
        return Err(SCOPE);
    }
    Ok(token_response(bearer, &scopes, created_at))
}

fn token_response(bearer: String, scopes: &[String], created_at: i64) -> Value {
    json!({"access_token":bearer, "token_type":"Bearer", "scope":scopes.join(" "), "created_at":created_at})
}

pub(super) async fn issue(
    State(instance): State<Instance>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    handle(instance, Endpoint::Issue, headers, body).await
}

pub(super) async fn revoke(
    State(instance): State<Instance>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    handle(instance, Endpoint::Revoke, headers, body).await
}

async fn handle(
    instance: Instance,
    endpoint: Endpoint,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let result = async {
        let request = parse(endpoint, &headers, &body.map_err(|_| INVALID)?)?;
        tokio::time::timeout(Duration::from_secs(3), execute(instance, request))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_requires_unambiguous_code_exchange_credentials() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            "application/json; charset=utf-8".parse().unwrap(),
        );
        let client = "a".repeat(64);
        let secret = "b".repeat(64);
        let verifier = "c".repeat(43);
        let body = json!({
            "grant_type":"authorization_code","client_id":client,"client_secret":secret,
            "redirect_uri":registration::ANDROID_CALLBACK,"code":"code","code_verifier":verifier,
        })
        .to_string();
        let request = parse(Endpoint::Issue, &headers, body.as_bytes()).unwrap();
        assert!(matches!(request.action, Action::Exchange { verifier:Some(v), .. } if v==verifier));
        let elk = body.replace("code_verifier", "scope");
        let request = parse(Endpoint::Issue, &headers, elk.as_bytes()).unwrap();
        assert!(matches!(
            request.action,
            Action::Exchange { verifier: None, .. }
        ));
        for invalid in [
            body.replacen('{', r#"{"code":"shadow","#, 1),
            body.replace("authorization_code", "client_credentials"),
            body.replace("code_verifier", "unknown"),
            body.replacen('{', r#"{"code_verifier":"shadow","#, 1),
            body.replacen('{', r#"{"scope":"read","scope":"write","#, 1),
            body.replace(&format!(r#""{verifier}""#), "null"),
            body.replace(&format!(r#""{verifier}""#), "42"),
            body.replacen('{', r#"{"scope":null,"#, 1),
            body.replacen('{', r#"{"scope":["read"],"#, 1),
            json!([
                "authorization_code",
                client,
                secret,
                registration::ANDROID_CALLBACK,
                "code",
                verifier
            ])
            .to_string(),
        ] {
            assert!(parse(Endpoint::Issue, &headers, invalid.as_bytes()).is_err());
        }
        assert!(parse(Endpoint::Revoke, &headers, body.as_bytes()).is_err());
        let revoke = json!({"client_id":client,"client_secret":secret,"token":"token"}).to_string();
        assert!(parse(Endpoint::Revoke, &headers, revoke.as_bytes()).is_ok());
        for extra in [
            r#"{"scope":"read","#,
            r#"{"code_verifier":"v","#,
            r#"{"token":"other","#,
        ] {
            let invalid = revoke.replacen('{', extra, 1);
            assert!(parse(Endpoint::Revoke, &headers, invalid.as_bytes()).is_err());
        }
        headers.insert(header::AUTHORIZATION, "Basic YTpi".parse().unwrap());
        assert!(parse(Endpoint::Revoke, &headers, revoke.as_bytes()).is_err());
        assert!(parse(Endpoint::Issue, &headers, body.as_bytes()).is_err());
        headers.remove(header::AUTHORIZATION);
        headers.append(header::CONTENT_TYPE, "application/json".parse().unwrap());
        assert!(parse(Endpoint::Issue, &headers, body.as_bytes()).is_err());
    }
}
