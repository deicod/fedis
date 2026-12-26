use super::{credential_details, profile, unavailable};
use crate::{Instance, database};
use axum::{
    Json,
    body::{Body, to_bytes},
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};
use std::time::Duration;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod pictures;

const TEXT_LIMIT: usize = 32 * 1024;
const FILE_LIMIT: usize = 8 * 1024 * 1024;
const MAX_NAME: usize = 256;
const MAX_NOTE: usize = 4096;
const MAX_FIELDS: usize = 4;
const MAX_FIELD_TEXT: usize = 255;

/// What a profile can hold, under the names of Mastodon v5.0.4
pub(crate) fn limits() -> Value {
    json!({
        "max_display_name_length": MAX_NAME,
        "max_note_length": MAX_NOTE,
        "max_profile_fields": MAX_FIELDS,
        "profile_field_name_limit": MAX_FIELD_TEXT,
        "profile_field_value_limit": MAX_FIELD_TEXT,
    })
}

#[derive(Default)]
struct Changes<'a> {
    images: [Option<&'a [u8]>; 2],
    locked: Option<bool>,
    discoverable: Option<bool>,
    indexable: Option<bool>,
    source: Defaults,
    name: Option<&'a str>,
    note: Option<String>,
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
    home_order: Option<String>,
    #[serde(default, deserialize_with = "present")]
    privacy: Option<String>,
    #[serde(default, deserialize_with = "present")]
    quote_policy: Option<Option<String>>,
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
        source.home_order.as_deref(),
        None | Some("activity" | "original")
    ) || !matches!(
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

// Keep file bytes opaque. Only text values and part headers require UTF-8.
fn split<'a>(input: &'a [u8], marker: &[u8]) -> Option<(&'a [u8], &'a [u8])> {
    let pos = memchr::memmem::find(input, marker)?;
    Some((&input[..pos], &input[pos + marker.len()..]))
}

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
    if fields.contains_key("content-transfer-encoding") {
        return None;
    }
    let disposition =
        std::str::from_utf8(fields.get(header::CONTENT_DISPOSITION)?.as_bytes()).ok()?;
    let (kind, param) = disposition.split_once(';')?;
    if !kind.eq_ignore_ascii_case("form-data") {
        return None;
    }
    let media = fields
        .get(header::CONTENT_TYPE)
        .map(|h| h.to_str().ok()?.parse::<mime::Mime>().ok());
    if let Some((name, filename)) = param.split_once(';') {
        let name = name.trim().strip_prefix("name=\"")?.strip_suffix('"')?;
        let filename = filename
            .trim()
            .strip_prefix("filename=\"")?
            .strip_suffix('"')?;
        if !matches!(name, "avatar" | "header")
            || filename.contains('"')
            || !matches!(
                media??.essence_str(),
                "image/png" | "image/jpeg" | "application/octet-stream"
            )
        {
            return None;
        }
        return Some(name.to_owned());
    }
    if let Some(media) = media {
        let media = media?;
        if media.essence_str() != "text/plain"
            || media
                .get_param(mime::CHARSET)
                .is_some_and(|c| c != mime::UTF_8)
        {
            return None;
        }
    }
    let name = param.trim().strip_prefix("name=")?;
    match name {
        "display_name" | "note" | "discoverable" | "indexable" => Some(name.to_owned()),
        _ => name
            .strip_prefix('"')?
            .strip_suffix('"')
            .filter(|n| !matches!(*n, "avatar" | "header"))
            .map(str::to_owned),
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
    let marker = format!("--{boundary}");
    let mut rest = body.strip_prefix(marker.as_bytes())?;
    let delimiter = format!("\r\n{marker}");
    let mut changes = Changes::default();
    // Bound storage before looking at client indexes. Parts may arrive in any order.
    let mut pairs = [(None, None); MAX_FIELDS];
    let mut count = 0;
    loop {
        let (part, tail) = split(rest.strip_prefix(b"\r\n")?, delimiter.as_bytes())?;
        let (headers, value) = split(part, b"\r\n\r\n")?;
        if headers.len() > 4096 {
            return None;
        }
        let name = part_name(std::str::from_utf8(headers).ok()?, value.len())?;
        if matches!(name.as_str(), "avatar" | "header") {
            let slot = usize::from(name == "header");
            if changes.images[slot].replace(value).is_some() {
                return None;
            }
        } else {
            let value = std::str::from_utf8(value).ok()?;
            if value.contains('\0') {
                return None;
            }
            match name.as_str() {
                "display_name" if changes.name.is_none() && value.chars().count() <= MAX_NAME => {
                    changes.name = Some(value)
                }
                "note" if changes.note.is_none() => {
                    // Browsers send each line break of a form as CRLF.
                    let note = value.replace("\r\n", "\n");
                    if note.chars().count() > MAX_NOTE {
                        return None;
                    }
                    changes.note = Some(note)
                }
                "discoverable" if changes.discoverable.is_none() => {
                    changes.discoverable = Some(value.parse().ok()?)
                }
                "indexable" if changes.indexable.is_none() => {
                    changes.indexable = Some(value.parse().ok()?)
                }
                part if value.chars().count() <= MAX_FIELD_TEXT => {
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
        }
        if matches!(tail, b"--" | b"--\r\n") {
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
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    axum::Extension(service): axum::Extension<crate::uploads::Service>,
    body: Body,
) -> Result<Response, Response> {
    let cache = [(header::CACHE_CONTROL, "no-store")];
    let error = |status, message: &str| {
        (status, cache.clone(), Json(json!({"error":message}))).into_response()
    };
    let actor = profile(&instance, headers.clone(), &["write", "write:accounts"]).await?;
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    let _slot = service.slots.try_acquire().map_err(|_| unavailable())?;
    let large = || error(StatusCode::PAYLOAD_TOO_LARGE, "Profile too large");
    let limit = if cfg!(all(target_os = "linux", target_arch = "x86_64"))
        && headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<mime::Mime>().ok())
            .is_some_and(|m| m.essence_str() == "multipart/form-data")
    {
        TEXT_LIMIT + 2 * FILE_LIMIT
    } else {
        TEXT_LIMIT
    };
    let body = tokio::time::timeout(Duration::from_secs(60), to_bytes(body, limit))
        .await
        .map_err(|_| error(StatusCode::REQUEST_TIMEOUT, "Request timed out"))?
        .map_err(|_| large())?;
    let changes = parse(&headers, &body).ok_or_else(|| {
        if body.len() > TEXT_LIMIT {
            large()
        } else {
            error(StatusCode::BAD_REQUEST, "Invalid profile settings")
        }
    })?;
    let mut overhead = body.len();
    for file in changes.images.iter().flatten() {
        if file.len() > FILE_LIMIT {
            return Err(large());
        }
        overhead -= file.len();
    }
    if overhead > TEXT_LIMIT {
        return Err(large());
    }
    if changes.images.iter().any(Option::is_some) {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        return pictures::save(&instance, &service, &actor.digest, changes).await;
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        return Err(unavailable());
    }
    if !matches!(
        changes.source.quote_policy.as_ref().map(Option::as_deref),
        None | Some(None | Some("public" | "nobody"))
    ) {
        return Err(error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Unsupported quote_policy",
        ));
    }
    let command =
        sqlx::query_scalar("SELECT fedis.update_profile($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)")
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
            .bind(changes.source.quote_policy.map(Option::unwrap_or_default))
            .bind(changes.source.home_order);
    save(&instance, command).await
}

type Command<'q> =
    sqlx::query::QueryScalar<'q, sqlx::Postgres, Option<String>, sqlx::postgres::PgArguments>;

/// Change the profile and answer with its credentials.
async fn save(instance: &Instance, command: Command<'_>) -> Result<Response, Response> {
    let cache = [(header::CACHE_CONTROL, "no-store")];
    let error = |status, message: &str| {
        (status, cache.clone(), Json(json!({"error":message}))).into_response()
    };
    let save = async {
        let mut conn = instance.pool.acquire().await.map_err(|_| unavailable())?;
        database::check_session(&mut conn, &instance.domain)
            .await
            .map_err(|_| unavailable())?;
        command.fetch_one(&mut *conn).await.map_err(|e| {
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

/// Take an image off the profile, as in Mastodon v5.0.4.
pub(crate) fn clear(slot: &'static str) -> axum::routing::MethodRouter<Instance> {
    axum::routing::delete(
        move |State(instance): State<Instance>, headers: HeaderMap| async move {
            let actor = profile(&instance, headers, &["write", "write:accounts"]).await?;
            let command = sqlx::query_scalar("SELECT fedis.clear_profile_image($1,$2)")
                .bind(actor.digest.as_slice())
                .bind(slot);
            save(&instance, command).await
        },
    )
}
