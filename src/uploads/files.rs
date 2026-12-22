use super::*;
use axum::http::{Method, Request};
use sha2::{Digest, Sha256};
use std::ops::Range;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod remote;

const MISSING: Status = Status::NOT_FOUND;
type FileInfo = (String, i64, String);

pub(crate) async fn serve(
    State(instance): State<Instance>,
    Extension(service): Extension<Service>,
    Extension(verifier): Extension<Option<Arc<crate::incoming::Service>>>,
    Path((id, version, variant)): Path<(String, String, String)>,
    request: Request<Body>,
) -> Response {
    let remote = id.starts_with('r');
    let read = async {
        let version = version.parse::<i64>().map_err(|_| MISSING)?;
        if !matches!(variant.as_str(), "full" | "preview") {
            return Err(MISSING);
        }
        let head = request.method() == Method::HEAD;
        let headers = request.headers().clone();
        let signed = headers.contains_key("signature") || headers.contains_key("signature-input");
        if signed && remote {
            return Err(MISSING);
        }
        let signer = if signed {
            Some(
                verifier
                    .as_ref()
                    .ok_or(MISSING)?
                    .media_signer(request)
                    .await
                    .map_err(|_| MISSING)?,
            )
        } else {
            None
        };
        let digest = headers
            .contains_key(header::AUTHORIZATION)
            .then(|| {
                verification::bearer(&headers)
                    .map(Sha256::digest)
                    .ok_or(MISSING)
            })
            .transpose()?;
        let admit = || service.slots.clone().try_acquire_owned().map_err(|_| BUSY);
        // Bound both workers and waiters before approaching the remote cache.
        let reserved = remote.then(admit).transpose()?;
        let lookup = async |_fetch: bool| {
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            if let Some(source) = id.strip_prefix('r') {
                let (post, position) = source.split_once('-').ok_or(MISSING)?;
                return remote::Read {
                    instance: &instance,
                    federation: verifier.as_deref().ok_or(BUSY)?,
                    store: service.store.as_ref().ok_or(BUSY)?,
                    post: post.parse().map_err(|_| MISSING)?,
                    position: position.parse().map_err(|_| MISSING)?,
                    revision: version,
                    small: variant == "preview",
                    digest: digest.as_ref().map(|d| d.as_slice()),
                }
                .resolve(_fetch)
                .await;
            }
            let id = id.parse::<i64>().map_err(|_| MISSING)?;
            sqlx::query_as::<_, FileInfo>("SELECT * FROM fedis.media_read($1,$2,$3,$4,$5)")
                .bind(id)
                .bind(version)
                .bind(&variant)
                .bind(digest.as_ref().map(|d| d.as_slice()))
                .bind(signer.as_deref())
                .fetch_optional(&mut *connection(&instance).await?)
                .await
                .map_err(|_| BUSY)?
                .ok_or(MISSING)
        };
        let info = lookup(true).await?;
        let (key, size, mime) = &info;
        if !matches!(
            mime.as_str(),
            "image/png" | "image/gif" | "audio/wav" | "video/x-yuv4mpeg"
        ) || *size <= 0
        {
            return Err(MISSING);
        }
        let size = *size as u64;
        let tag = if remote {
            format!("\"{}\"", hex::encode(Sha256::digest(key.as_bytes())))
        } else {
            format!("\"{id}-{version}-{variant}\"")
        };
        let (status, span) = selection(&headers, head, &tag, size);
        let reader = service.store.as_ref().ok_or(BUSY)?.clone();
        let slot = match reserved {
            Some(slot) => slot,
            None => admit()?,
        };
        let key = Key::parse(key).ok_or(MISSING)?;
        let (offset, bytes) = storage_range(head, &span, size);
        let file = tokio::task::spawn_blocking(move || reader.read(&key, offset, bytes))
            .await
            .map_err(|_| BUSY)?
            .map_err(|_| MISSING)?;
        if lookup(false).await? != info {
            return Err(MISSING);
        }
        let mut response = Response::builder()
            .status(status)
            .header(header::ETAG, tag)
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CONTENT_TYPE, mime)
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
        if status == Status::RANGE_NOT_SATISFIABLE {
            response = response.header(header::CONTENT_RANGE, format!("bytes */{size}"));
        } else if status == Status::PARTIAL_CONTENT {
            response = response.header(
                header::CONTENT_RANGE,
                format!("bytes {}-{}/{size}", span.start, span.end - 1),
            );
        }
        let length = span.end - span.start;
        if status != Status::NOT_MODIFIED {
            response = response.header(header::CONTENT_LENGTH, length);
        }
        let body = if head || length == 0 {
            Body::empty()
        } else {
            stream(file.into_inner(), length, slot)
        };
        response.body(body).map_err(|_| BUSY)
    };
    let mut response = timeout(Duration::from_secs(if remote { 35 } else { 15 }), read)
        .await
        .unwrap_or(Err(BUSY))
        .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("private, no-store"),
    );
    response
}

// Keep storage work and buffered bytes bounded even when the peer stops reading.
fn stream(
    file: std::fs::File,
    mut remaining: u64,
    slot: tokio::sync::OwnedSemaphorePermit,
) -> Body {
    use tokio::io::AsyncReadExt;
    let (tx, rx) = tokio::sync::mpsc::channel::<io::Result<Vec<u8>>>(1);
    tokio::spawn(async move {
        let _slot = slot;
        let mut file = tokio::fs::File::from_std(file);
        let send = async {
            while remaining > 0 {
                let mut chunk = vec![0; remaining.min(65536) as usize];
                file.read_exact(&mut chunk).await?;
                remaining -= chunk.len() as u64;
                if tx.send(Ok(chunk)).await.is_err() {
                    break;
                }
            }
            Ok::<_, io::Error>(())
        };
        if let Err(e) = timeout(Duration::from_secs(60), send)
            .await
            .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
        {
            let _ = tx.try_send(Err(e));
        }
    });
    Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|chunk| (chunk, rx))
    }))
}

fn selection(headers: &HeaderMap, head: bool, tag: &str, size: u64) -> (Status, Range<u64>) {
    let matches = |name, weak: bool| {
        headers
            .get_all(name)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .map(str::trim)
            .any(|s| s == "*" || s == tag || (weak && s.strip_prefix("W/") == Some(tag)))
    };
    if headers.contains_key(header::IF_MATCH) && !matches(header::IF_MATCH, false) {
        return (Status::PRECONDITION_FAILED, 0..0);
    }
    if matches(header::IF_NONE_MATCH, true) {
        return (Status::NOT_MODIFIED, 0..0);
    }
    if head
        || !headers.contains_key(header::RANGE)
        || headers.get(header::IF_RANGE).is_some_and(|v| v != tag)
    {
        return (Status::OK, 0..size);
    }
    let mut values = headers.get_all(header::RANGE).iter();
    let range = values
        .next()
        .and_then(|v| v.to_str().ok())
        .and_then(|v| single_range(v, size));
    match range {
        Some(span) if values.next().is_none() => (Status::PARTIAL_CONTENT, span),
        _ => (Status::RANGE_NOT_SATISFIABLE, 0..0),
    }
}

fn single_range(value: &str, size: u64) -> Option<Range<u64>> {
    let (unit, spec) = value.split_once('=')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (start, end) = spec.split_once('-')?;
    let number = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| s.parse::<u64>().ok())
            .flatten()
    };
    let span = if start.is_empty() {
        size.saturating_sub(number(end)?)..size
    } else {
        number(start)?..if end.is_empty() {
            size
        } else {
            number(end)?.saturating_add(1).min(size)
        }
    };
    (!span.is_empty()).then_some(span)
}

// A zero-byte read at EOF checks the expected size without fetching a body.
fn storage_range(head: bool, span: &Range<u64>, size: u64) -> (u64, u64) {
    if head || span.is_empty() {
        (size, 0)
    } else {
        (span.start, span.end - span.start)
    }
}

#[test]
fn fetch_only_response_bytes() {
    assert_eq!(storage_range(true, &(0..100), 100), (100, 0));
    assert_eq!(storage_range(false, &(0..0), 100), (100, 0));
    assert_eq!(storage_range(false, &(0..1), 100), (0, 1));
    assert_eq!(storage_range(false, &(20..25), 100), (20, 5));
}
