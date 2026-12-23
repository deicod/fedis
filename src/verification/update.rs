use super::{credential_details, profile, unavailable};
use crate::{Instance, database};
use axum::{
    Json,
    body::Bytes,
    extract::{State, rejection::BytesRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{json, value::RawValue};
use std::time::Duration;

#[derive(Default)]
struct Changes<'a> {
    locked: Option<bool>,
    discoverable: Option<bool>,
    indexable: Option<bool>,
    source: Defaults,
    name: Option<&'a str>,
    note: Option<&'a str>,
    fields: Option<(Vec<&'a str>, Vec<&'a str>)>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings<'a> {
    locked: Option<bool>,
    discoverable: Option<bool>,
    indexable: Option<bool>,
    #[serde(borrow)]
    source: Option<&'a RawValue>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Defaults {
    #[serde(default, deserialize_with = "present")]
    privacy: Option<String>,
    #[serde(default, deserialize_with = "present")]
    quote_policy: Option<String>,
    #[serde(default, deserialize_with = "present")]
    language: Option<Option<String>>,
}

fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

// Serde also accepts positional arrays for structs. Require named objects
// at both levels and let the derived parsers reject duplicate keys.
fn settings(body: &[u8]) -> Option<Changes<'_>> {
    let object = std::str::from_utf8(body)
        .ok()?
        .trim_start_matches([' ', '\t', '\r', '\n']);
    if !object.starts_with('{') {
        return None;
    }
    let input: Settings = serde_json::from_str(object).ok()?;
    let source: Defaults = match input.source {
        Some(raw) if raw.get().starts_with('{') => serde_json::from_str(raw.get()).ok()?,
        Some(_) => return None,
        None => Defaults::default(),
    };
    if !matches!(
        source.privacy.as_deref(),
        None | Some("public" | "unlisted" | "private" | "direct")
    ) || source
        .language
        .as_ref()
        .and_then(Option::as_ref)
        .is_some_and(|tag| tag.len() > 64 || !crate::statuses::valid_language(tag))
    {
        return None;
    }
    Some(Changes {
        locked: input.locked,
        discoverable: input.discoverable,
        indexable: input.indexable,
        source,
        ..Changes::default()
    })
}

// Android sends UTF-8 text parts with optional byte lengths. Accept only
// this subset so files, ambiguous dispositions and truncated forms fail closed.
fn part_name(headers: &str, size: usize) -> Option<String> {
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
    let name = param.trim().strip_prefix("name=")?;
    match name {
        "display_name" | "note" | "discoverable" | "indexable" => Some(name.to_owned()),
        _ => name.strip_prefix('"')?.strip_suffix('"').map(str::to_owned),
    }
}

fn parse<'a>(headers: &HeaderMap, body: &'a [u8]) -> Option<Changes<'a>> {
    let mut types = headers.get_all(header::CONTENT_TYPE).iter();
    let media = types.next()?.to_str().ok()?.parse::<mime::Mime>().ok()?;
    if types.next().is_some() {
        return None;
    }
    if media.essence_str() == "application/json" {
        return settings(body);
    }
    if media.essence_str() != "multipart/form-data" {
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
    // Bound storage before looking at client indexes. Parts may arrive in any order.
    let mut pairs = [(None, None); 4];
    let mut count = 0;
    loop {
        let (part, tail) = rest.strip_prefix("\r\n")?.split_once(&delimiter)?;
        let (headers, value) = part.split_once("\r\n\r\n")?;
        match part_name(headers, value.len())?.as_str() {
            "display_name" if changes.name.is_none() && value.chars().count() <= 256 => {
                changes.name = Some(value)
            }
            "note" if changes.note.is_none() && value.chars().count() <= 4096 => {
                changes.note = Some(value)
            }
            "discoverable" if changes.discoverable.is_none() => {
                changes.discoverable = Some(value.parse().ok()?)
            }
            "indexable" if changes.indexable.is_none() => {
                changes.indexable = Some(value.parse().ok()?)
            }
            part if value.chars().count() <= 255 => {
                let (index, key) = part.strip_prefix("fields_attributes[")?.split_once("][")?;
                let [digit @ b'0'..=b'3'] = index.as_bytes() else {
                    return None;
                };
                let i = usize::from(digit - b'0');
                count = count.max(i + 1);
                match key {
                    "name]" if pairs[i].0.is_none() => pairs[i].0 = Some(value),
                    "value]" if pairs[i].1.is_none() => pairs[i].1 = Some(value),
                    _ => return None,
                }
            }
            _ => return None,
        }
        if matches!(tail, "--" | "--\r\n") {
            break;
        }
        rest = tail;
    }
    if count > 0 {
        let mut names = Vec::new();
        let mut values = Vec::new();
        for &(name, value) in &pairs[..count] {
            let (name, value) = (name?, value?);
            if name.is_empty() && value.is_empty() && count == 1 {
                break; // Android clears the collection with one empty pair.
            }
            if name.trim().is_empty() {
                return None;
            }
            names.push(name);
            values.push(value);
        }
        changes.fields = Some((names, values));
    }
    Some(changes)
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
        .ok_or_else(|| error(StatusCode::BAD_REQUEST, "Invalid profile settings"))?;
    if !matches!(
        changes.source.quote_policy.as_deref(),
        None | Some("public" | "nobody")
    ) {
        return Err(error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Unsupported quote_policy",
        ));
    }
    let save = async {
        let mut conn = instance.pool.acquire().await.map_err(|_| unavailable())?;
        database::check_session(&mut conn, &instance.domain)
            .await
            .map_err(|_| unavailable())?;
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT fedis.update_profile($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
        )
        .bind(actor.digest.as_slice())
        .bind(changes.name)
        .bind(changes.note)
        .bind(changes.fields.as_ref().map(|(names, _)| names.as_slice()))
        .bind(changes.fields.as_ref().map(|(_, values)| values.as_slice()))
        .bind(changes.locked)
        .bind(changes.discoverable)
        .bind(changes.indexable)
        .bind(changes.source.privacy)
        .bind(changes.source.language.map(Option::unwrap_or_default))
        .bind(changes.source.quote_policy)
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
