use super::*;
use axum::http::{Method, Request};
use sha2::{Digest, Sha256};
use std::ops::Range;
use tokio::sync::OwnedSemaphorePermit;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod remote;
#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
pub(crate) use remote::DECODES;

const MISSING: Status = Status::NOT_FOUND;
const LOCAL: Duration = Duration::from_secs(15);
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const REMOTE: Duration = Duration::from_secs(35);
// A page asks for all its images at once. Let them take turns.
const WAIT: Duration = Duration::from_secs(5);
// Shorter than WAIT, so that a turn always comes.
const PROMPT: Duration = Duration::from_secs(2);
const DEADLINE: Duration = Duration::from_secs(60);
const NO_STORE: &str = "private, no-store";
const KEEP: &str = "private, max-age=300";

/// Object key, size, type and whether everyone may read the file.
type FileInfo = (String, i64, String, bool);

/// Room for reads, apart from the upload slots. A reader that has not taken
/// its file within PROMPT moves to `slow`, which counts started mebibytes.
#[derive(Clone)]
pub(crate) struct Reads {
    waiting: Arc<Semaphore>,
    pub(crate) active: Arc<Semaphore>,
    slow: Arc<Semaphore>,
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    queue: Arc<remote::Queue>,
}

impl Reads {
    pub(super) fn new() -> Self {
        Self {
            waiting: Arc::new(Semaphore::new(128)),
            active: Arc::new(Semaphore::new(16)),
            slow: Arc::new(Semaphore::new(128)),
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            queue: Arc::new(remote::Queue::new()),
        }
    }

    async fn admit(&self) -> Result<OwnedSemaphorePermit, Status> {
        let _waiting = self.waiting.try_acquire().map_err(|_| BUSY)?;
        timeout(WAIT, self.active.clone().acquire_owned())
            .await
            .map_err(|_| BUSY)?
            .map_err(|_| BUSY)
    }
}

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
        let digest: Option<[u8; 32]> = headers
            .contains_key(header::AUTHORIZATION)
            .then(|| {
                verification::bearer(&headers)
                    .map(|token| Sha256::digest(token).into())
                    .ok_or(MISSING)
            })
            .transpose()?;
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if let Some(source) = id.strip_prefix('r') {
            let (post, position) = source.split_once('-').ok_or(MISSING)?;
            let file = remote::Read {
                instance: instance.clone(),
                federation: verifier.ok_or(BUSY)?,
                store: service.store.clone().ok_or(BUSY)?,
                queue: service.reads.queue.clone(),
                target: remote::Target::Attachment {
                    post: post.parse().map_err(|_| MISSING)?,
                    position: position.parse().map_err(|_| MISSING)?,
                    revision: version,
                    small: variant == "preview",
                    digest,
                },
            };
            return file.serve(&service, &headers, head).await;
        }
        let id = id.parse::<i64>().map_err(|_| MISSING)?;
        let lookup = async || {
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
        let info = lookup().await?;
        let tag = format!("\"{id}-{version}-{variant}\"");
        deliver(&service, &headers, head, tag, info, lookup).await
    };
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    let limit = if remote { REMOTE } else { LOCAL };
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    let limit = LOCAL;
    let mut response = timeout(limit, read)
        .await
        .unwrap_or(Err(BUSY))
        .into_response();
    response
        .headers_mut()
        .entry(header::CACHE_CONTROL)
        .or_insert(header::HeaderValue::from_static(NO_STORE));
    response
}

/// Serve a remote avatar, header or link picture that everyone may see.
/// The caller checks the account or post before and after this call.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(crate) async fn picture(
    instance: &Instance,
    federation: &Arc<crate::incoming::Service>,
    service: &Service,
    headers: &HeaderMap,
    author: &url::Url,
    source: &url::Url,
) -> Result<Response, Status> {
    let read = async {
        let Some(store) = service.store.clone() else {
            let (bytes, mime) =
                remote::uncached(federation, &service.reads.queue, author, source).await?;
            return Ok((
                [
                    (header::CONTENT_TYPE, mime),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                    (header::CACHE_CONTROL, KEEP),
                ],
                bytes,
            )
                .into_response());
        };
        let file = remote::Read {
            instance: instance.clone(),
            federation: federation.clone(),
            store,
            queue: service.reads.queue.clone(),
            target: remote::Target::Picture {
                author: author.clone(),
                source: source.clone(),
            },
        };
        file.serve(service, headers, false).await
    };
    timeout(REMOTE, read).await.unwrap_or(Err(BUSY))
}

/// Wait for a turn, open the file and check access again before the answer.
async fn deliver(
    service: &Service,
    headers: &HeaderMap,
    head: bool,
    tag: String,
    info: FileInfo,
    recheck: impl AsyncFnOnce() -> Result<FileInfo, Status>,
) -> Result<Response, Status> {
    let (key, size, mime, everyone) = &info;
    if !matches!(
        mime.as_str(),
        "image/png" | "image/jpeg" | "image/gif" | "audio/wav" | "video/x-yuv4mpeg"
    ) || *size <= 0
    {
        return Err(MISSING);
    }
    let size = *size as u64;
    let (status, span) = selection(headers, head, &tag, size);
    let reader = service.store.as_ref().ok_or(BUSY)?.clone();
    let key = Key::parse(key).ok_or(MISSING)?;
    let slot = service.reads.admit().await?;
    let (offset, bytes) = storage_range(head, &span, size);
    let file = tokio::task::spawn_blocking(move || reader.read(&key, offset, bytes))
        .await
        .map_err(|_| BUSY)?
        .map_err(|_| MISSING)?;
    if recheck().await? != info {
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
    if *everyone && (status.is_success() || status == Status::NOT_MODIFIED) {
        response = response.header(header::CACHE_CONTROL, KEEP);
    }
    let body = if head || length == 0 {
        Body::empty()
    } else {
        stream(file.into_inner(), length, slot, service.reads.slow.clone())
    };
    response.body(body).map_err(|_| BUSY)
}

// Keep storage work and buffered bytes bounded even when the peer stops reading.
fn stream(
    file: std::fs::File,
    length: u64,
    slot: OwnedSemaphorePermit,
    slow: Arc<Semaphore>,
) -> Body {
    use tokio::io::AsyncReadExt;
    let (tx, rx) = tokio::sync::mpsc::channel::<io::Result<Vec<u8>>>(1);
    tokio::spawn(async move {
        let mut file = tokio::fs::File::from_std(file);
        let mut remaining = length;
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
        tokio::pin!(send);
        let result = match timeout(PROMPT, &mut send).await {
            Ok(result) => result,
            // Cut a slow reader when there is no room rather than keep
            // everyone else waiting. The length exposes a short body.
            Err(_) => match slow.try_acquire_many_owned(length.div_ceil(1 << 20) as u32) {
                Ok(_room) => {
                    drop(slot);
                    timeout(DEADLINE - PROMPT, send)
                        .await
                        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
                }
                Err(_) => Err(io::ErrorKind::TimedOut.into()),
            },
        };
        if let Err(e) = result {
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

#[tokio::test(start_paused = true)]
async fn slow_readers_leave_their_slots() {
    let reads = Reads::new();
    let start = |size: u64| {
        let (reads, file) = (reads.clone(), tempfile::tempfile().unwrap());
        async move {
            file.set_len(size).unwrap();
            stream(file, size, reads.admit().await.unwrap(), reads.slow)
        }
    };
    let taken = async |body: Body| axum::body::to_bytes(body, usize::MAX).await.ok();
    // Every slot belongs to a reader that takes nothing.
    let mut stuck = Vec::new();
    for _ in 0..16 {
        stuck.push(start(16 << 20).await);
    }
    assert!(reads.active.try_acquire().is_err());
    let small = start(300_000).await;
    assert_eq!(taken(small).await.unwrap().len(), 300_000);
    // Eight of them found room to continue. The others were cut.
    while reads.active.available_permits() < 16 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(reads.slow.available_permits(), 0);
    let mut whole = 0;
    for body in stuck {
        whole += usize::from(taken(body).await.is_some_and(|b| b.len() == 16 << 20));
    }
    assert_eq!(whole, 8);
    assert_eq!(reads.slow.available_permits(), 128);
    // The queue for a slot is short in time and in length.
    let held = reads.active.clone().acquire_many_owned(16).await.unwrap();
    assert_eq!(reads.admit().await.err(), Some(BUSY));
    let line = reads.waiting.clone().acquire_many_owned(128).await.unwrap();
    assert_eq!(reads.admit().await.err(), Some(BUSY));
    drop((held, line));
    assert!(reads.admit().await.is_ok());
}
