use crate::{Instance, database::applications::random_value, registration, session};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, StatusCode, header::*},
    response::{Html, IntoResponse, Redirect, Response},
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
    create: bool,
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
        || !matches!(get("prompt"), None | Some("login" | "create"))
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
    let callback = get("redirect_uri").ok_or(INVALID)?.to_owned();
    let create = get("prompt") == Some("create");
    if (create || callback == registration::ANDROID_CALLBACK) && challenge.is_none() {
        return Err(INVALID);
    }
    if let Some((_, query)) = callback.split_once('?')
        && url::form_urlencoded::parse(query.as_bytes())
            .any(|(key, _)| matches!(key.as_ref(), "code" | "state" | "error"))
    {
        return Err(INVALID);
    }
    Ok(Request {
        scopes: registration::scopes(get("scope").unwrap_or("read")).ok_or(SCOPE)?,
        create,
        login: force || get("prompt").is_some(),
        client: fields.remove("client_id").ok_or(INVALID)?,
        callback,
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
    if request.create && !instance.signup_enabled().await {
        return Err(INVALID);
    }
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
    let mut response = if headers
        .get(ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/html"))
    {
        let suffix = if request.create { "?create=1" } else { "" };
        Redirect::to(&format!("/oauth/consent/{handle}{suffix}")).into_response()
    } else {
        Json(json!({"interaction":handle})).into_response()
    };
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

const DENIED: StatusCode = StatusCode::FORBIDDEN;
const UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

pub(super) fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// What the scopes permit, in the words of the client's list of apps
fn rights(scopes: &[String]) -> String {
    let words = [
        ("read", "read"),
        ("write", "write and change"),
        ("follow", "manage follows"),
        ("push", "receive alerts"),
        ("profile", "see who you are"),
        ("admin", "moderate"),
    ];
    let named: Vec<_> = words
        .iter()
        .filter(|(part, _)| scopes.iter().any(|s| s.split(':').next() == Some(part)))
        .map(|(_, text)| *text)
        .collect();
    match named.as_slice() {
        [first, second] => format!("{first} and {second}"),
        [first @ .., last] if !first.is_empty() => format!("{}, and {last}", first.join(", ")),
        _ => named.concat(),
    }
}

fn page(body: String) -> Response {
    (
        [
            (
                CONTENT_SECURITY_POLICY,
                "default-src 'none'; style-src 'self'; font-src 'self'; frame-ancestors 'none'; base-uri 'none'",
            ),
            (REFERRER_POLICY, "strict-origin"),
            (CACHE_CONTROL, "no-store"),
        ],
        // A proxy may append no-referrer, causing a native form POST to
        // send Origin: null. Keep the origin without disclosing the handle.
        Html(format!(
            r#"<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="referrer" content="strict-origin">
<title>App access · Fedis</title>
<link rel="stylesheet" href="/pages.css">
<main>
{body}
</main>
</html>
"#
        )),
    )
        .into_response()
}

pub(super) async fn show(
    State(instance): State<Instance>,
    headers: HeaderMap,
    Path(handle): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<Response, StatusCode> {
    let id = session::session_id(&headers, &instance.domain)?.ok_or(DENIED)?;
    let create = query.as_deref() == Some("create=1");
    let after = match query {
        _ if create => 0,
        Some(q) => q
            .strip_prefix("after=")
            .ok_or(DENIED)?
            .parse()
            .map_err(|_| DENIED)?,
        None => 0,
    };
    consent(&instance, id, handle, None, None, after, create).await
}

pub(super) async fn decide(
    State(instance): State<Instance>,
    headers: HeaderMap,
    Path(handle): Path<String>,
    body: Bytes,
) -> Result<Response, StatusCode> {
    if session::single(&headers, CONTENT_TYPE)? != "application/x-www-form-urlencoded" {
        return Err(DENIED);
    }
    let (mut csrf, mut member, mut approve) = (None, None, None);
    for (key, value) in url::form_urlencoded::parse(&body) {
        match key.as_ref() {
            "csrf" if csrf.is_none() => csrf = Some(value),
            "membership" if member.is_none() => member = Some(value.parse().map_err(|_| DENIED)?),
            "decision" if approve.is_none() => {
                approve = Some(match value.as_ref() {
                    "approve" => true,
                    "deny" => false,
                    _ => return Err(DENIED),
                })
            }
            _ => return Err(DENIED),
        }
    }
    if approve.ok_or(DENIED)? != member.is_some() {
        return Err(DENIED);
    }
    let id = session::protected(&headers, &instance.domain, &csrf.ok_or(DENIED)?)?;
    consent(&instance, id, handle, approve, member, 0, false).await
}

async fn consent(
    instance: &Instance,
    id: String,
    handle: String,
    approve: Option<bool>,
    member: Option<i64>,
    after: i64,
    create: bool,
) -> Result<Response, StatusCode> {
    if handle.len() != 64 || !handle.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(DENIED);
    }
    let code = if approve == Some(true) {
        Some(random_value().map_err(|_| UNAVAILABLE)?)
    } else {
        None
    };
    let mut tx = instance.pool.begin().await.map_err(|_| UNAVAILABLE)?;
    let (user, _) = session::current(&mut tx, &id).await?;
    let (name, callback, scopes, state, login): (
        String,
        String,
        Vec<String>,
        Option<String>,
        bool,
    ) = sqlx::query_as("SELECT * FROM fedis.consent($1,$2,$3,$4,$5)")
        .bind(session::digest(&id))
        .bind(session::digest(&handle))
        .bind(approve)
        .bind(member)
        .bind(code.as_deref().map(session::digest))
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| UNAVAILABLE)?
        .ok_or(DENIED)?;
    if login && create && user.is_none() {
        drop(tx);
        return crate::enroll::signup(State(instance.clone())).await;
    }
    if login {
        // Only static pages need JavaScript. Keep consent and the
        // out-of-band code page script-free, including untrusted app text.
        return Ok((
            [
                (CONTENT_SECURITY_POLICY, "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"),
                (CACHE_CONTROL, "no-store"),
                (REFERRER_POLICY, "no-referrer"),
            ],
            Html(crate::enroll::with_recovery(
                include_str!("oauth_login.html"),
                crate::web::offered(),
            )),
        ).into_response());
    }
    // Roll back the provisional code unless this login can act as staff.
    if approve == Some(true) && scopes.iter().any(|scope| scope.starts_with("admin:")) {
        let verified: bool = sqlx::query_scalar("SELECT fedis.staff_session($1,$2)")
            .bind(session::digest(&id))
            .bind(member)
            .fetch_one(&mut *tx)
            .await
            .map_err(|_| UNAVAILABLE)?;
        if !verified {
            return Err(DENIED);
        }
    }
    let response = if approve.is_some() {
        finish(&callback, state.as_deref(), code.as_deref())?
    } else {
        let profiles: Vec<(i64,String)> = sqlx::query_as(
            "SELECT membership_id, username FROM fedis.active_memberships($1) WHERE membership_id > $2 ORDER BY membership_id LIMIT 101")
            .bind(user).bind(after).fetch_all(&mut *tx).await.map_err(|_| UNAVAILABLE)?;
        let mut options = String::new();
        for (membership, username) in profiles.iter().take(100) {
            options.push_str(&format!(r#"<label class="choice"><input required type="radio" name="membership" value="{membership}"><bdi>@{}</bdi></label>"#,escape(username)));
        }
        if profiles.len() > 100 {
            options.push_str(&format!(
                r#"<a href="?after={}">More profiles</a>"#,
                profiles[99].0
            ));
        }
        let csrf = session::csrf(&id);
        page(format!(
            r#"<h1>Give <bdi>{}</bdi> access?</h1>
<p>It can then {} for the profile you choose.</p>
<form method="post"><input type="hidden" name="csrf" value="{csrf}">
<fieldset><legend>Choose a profile</legend>{options}</fieldset>
<button class="main" name="decision" value="approve">Approve</button></form>
<form method="post"><input type="hidden" name="csrf" value="{csrf}">
<button name="decision" value="deny">Deny</button></form>
<section class="apart hint"><p>Requested scopes: {}</p>
<p>The answer goes to <bdi>{}</bdi></p></section>"#,
            escape(&name),
            rights(&scopes),
            escape(&scopes.join(" ")),
            escape(&callback)
        ))
    };
    tx.commit().await.map_err(|_| UNAVAILABLE)?;
    Ok(response)
}

fn finish(callback: &str, state: Option<&str>, code: Option<&str>) -> Result<Response, StatusCode> {
    let result = code.map_or(("error", "access_denied"), |c| ("code", c));
    if callback == "urn:ietf:wg:oauth:2.0:oob" {
        return Ok(page(format!(
            "<h1>{}</h1><p>{} <code>{}</code></p>{}",
            if code.is_some() {
                "Copy this code into the app"
            } else {
                "The app gets no access"
            },
            result.0,
            result.1,
            state.map_or_else(String::new, |s| format!("<pre>state {}</pre>", escape(s)))
        )));
    }
    let mut params = url::form_urlencoded::Serializer::new(String::new());
    params.append_pair(result.0, result.1);
    if let Some(state) = state {
        params.append_pair("state", state);
    }
    let separator = if callback.contains('?') { '&' } else { '?' };
    let location = format!("{callback}{separator}{}", params.finish());
    Ok((
        StatusCode::SEE_OTHER,
        [
            (LOCATION, location),
            (CACHE_CONTROL, "no-store".into()),
            (REFERRER_POLICY, "no-referrer".into()),
        ],
    )
        .into_response())
}
