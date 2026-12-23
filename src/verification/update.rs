use super::{credential_details, profile, unavailable};
use crate::{Instance, database};
use axum::{
    Json,
    body::Bytes,
    extract::{State, rejection::BytesRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;
use std::time::Duration;

#[derive(Default)]
struct Changes<'a> {
    name: Option<&'a str>,
    note: Option<&'a str>,
}

// Android sends UTF-8 text parts with optional byte lengths. Accept only
// this subset so files, ambiguous dispositions and truncated forms fail closed.
fn part_name(headers: &str, size: usize) -> Option<&str> {
    let mut fields = HeaderMap::new();
    for line in headers.split("\r\n") {
        let (key, value) = line.split_once(':')?;
        let key = header::HeaderName::from_bytes(key.as_bytes()).ok()?;
        let value = header::HeaderValue::from_str(value.trim_matches([' ', '\t'])).ok()?;
        if fields.insert(key, value).is_some() {
            return None;
        }
    }
    if let Some(len) = fields.get(header::CONTENT_LENGTH)
        && len.to_str().ok()?.parse::<usize>().ok()? != size
    {
        return None;
    }
    if let Some(media) = fields.get(header::CONTENT_TYPE) {
        let media = media.to_str().ok()?.parse::<mime::Mime>().ok()?;
        if media.essence_str() != "text/plain"
            || media
                .get_param(mime::CHARSET)
                .is_some_and(|c| c != mime::UTF_8)
        {
            return None;
        }
    }
    if fields.contains_key("content-transfer-encoding") {
        return None;
    }
    let disposition = fields.get(header::CONTENT_DISPOSITION)?.to_str().ok()?;
    let (kind, param) = disposition.split_once(';')?;
    if !kind.eq_ignore_ascii_case("form-data") {
        return None;
    }
    match param.trim() {
        "name=\"display_name\"" | "name=display_name" => Some("display_name"),
        "name=\"note\"" | "name=note" => Some("note"),
        _ => None,
    }
}

fn parse<'a>(headers: &HeaderMap, body: &'a [u8]) -> Option<Changes<'a>> {
    let mut types = headers.get_all(header::CONTENT_TYPE).iter();
    let media = types.next()?.to_str().ok()?.parse::<mime::Mime>().ok()?;
    if types.next().is_some() || media.essence_str() != "multipart/form-data" {
        return None;
    }
    let mut boundaries = media.params().filter(|(k, _)| *k == mime::BOUNDARY);
    let boundary = boundaries.next()?.1.as_str();
    if boundaries.next().is_some()
        || !(1..=70).contains(&boundary.len())
        || !boundary
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"'()+_,-./:=?".contains(&b))
    {
        return None;
    }
    let body = std::str::from_utf8(body).ok()?;
    if body.contains('\0') {
        return None;
    }
    let marker = format!("--{boundary}");
    let mut rest = body.strip_prefix(&marker)?;
    let delimiter = format!("\r\n{marker}");
    let mut changes = Changes::default();
    loop {
        let (part, tail) = rest.strip_prefix("\r\n")?.split_once(&delimiter)?;
        let (headers, value) = part.split_once("\r\n\r\n")?;
        match part_name(headers, value.len())? {
            "display_name" if changes.name.is_none() && value.chars().count() <= 256 => {
                changes.name = Some(value)
            }
            "note" if changes.note.is_none() && value.chars().count() <= 4096 => {
                changes.note = Some(value)
            }
            _ => return None,
        }
        if matches!(tail, "--" | "--\r\n") {
            return Some(changes);
        }
        rest = tail;
    }
}

pub(crate) async fn update(
    State(instance): State<Instance>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Response> {
    let cache = [(header::CACHE_CONTROL, "no-store")];
    let error = |status, message: &str| {
        (status, cache.clone(), Json(json!({"error":message}))).into_response()
    };
    let actor = profile(&instance, headers.clone(), &["write", "write:accounts"]).await?;
    let body = body.map_err(|e| error(e.status(), "Invalid request body"))?;
    let changes = parse(&headers, &body)
        .ok_or_else(|| error(StatusCode::BAD_REQUEST, "Invalid profile form"))?;
    let save = async {
        let mut conn = instance.pool.acquire().await.map_err(|_| unavailable())?;
        database::check_session(&mut conn, &instance.domain)
            .await
            .map_err(|_| unavailable())?;
        sqlx::query_scalar::<_, Option<String>>("SELECT fedis.update_profile_text($1,$2,$3)")
            .bind(actor.digest.as_slice())
            .bind(changes.name)
            .bind(changes.note)
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| {
                if e.as_database_error().and_then(|e| e.code()).as_deref() == Some("42501") {
                    error(StatusCode::FORBIDDEN, "This action is not allowed")
                } else {
                    unavailable()
                }
            })
    };
    let details = tokio::time::timeout(Duration::from_secs(3), save)
        .await
        .map_err(|_| unavailable())??
        .ok_or_else(|| error(StatusCode::UNAUTHORIZED, "invalid_token"))?;
    Ok((cache, Json(credential_details(Some(&details))?)).into_response())
}
