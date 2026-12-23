//! Fetch on demand, in turns. The database lease coalesces misses across
//! processes without keeping a connection while idle.
use super::*;
use crate::{domain_policy::Operation, incoming, media::video, outbound};
use sqlx::Row;
use std::{collections::HashMap, sync::Mutex};
use url::Url;

const POLL: Duration = Duration::from_millis(200);
// Below the 45 seconds of a lease.
const FETCH: Duration = Duration::from_secs(40);

/// Bound readers of missing files and the work on their behalf. An origin
/// serves one transfer at a time, so its queue never occupies the workers.
pub(super) struct Queue {
    waiting: Semaphore,
    work: Arc<Semaphore>,
    origins: Mutex<HashMap<String, Arc<Semaphore>>>,
}

struct Turn {
    origin: OwnedSemaphorePermit,
    _work: OwnedSemaphorePermit,
}

impl Queue {
    pub(super) fn new() -> Self {
        Self {
            waiting: Semaphore::new(128),
            work: Arc::new(Semaphore::new(4)),
            origins: Default::default(),
        }
    }

    async fn turn(&self, source: &Url) -> Result<Turn, Status> {
        let origin = {
            let mut origins = self.origins.lock().map_err(|_| BUSY)?;
            // Each reader in line and each transfer holds a reference.
            origins.retain(|_, line| Arc::strong_count(line) > 1);
            origins
                .entry(source.origin().ascii_serialization())
                .or_insert_with(|| Arc::new(Semaphore::new(1)))
                .clone()
        };
        Ok(Turn {
            origin: origin.acquire_owned().await.map_err(|_| BUSY)?,
            _work: self.work.clone().acquire_owned().await.map_err(|_| BUSY)?,
        })
    }
}

#[derive(Clone)]
pub(super) enum Target {
    Attachment {
        post: i64,
        revision: i64,
        position: i32,
        small: bool,
        digest: Option<[u8; 32]>,
    },
    Picture {
        author: Url,
        source: Url,
    },
}

#[derive(Clone)]
pub(super) struct Read {
    pub instance: Instance,
    pub federation: Arc<incoming::Service>,
    pub store: Arc<Store>,
    pub queue: Arc<Queue>,
    pub target: Target,
}

struct Source {
    id: Vec<u8>,
    author: Url,
    url: Url,
    reader: Option<String>,
    icon: bool,
}

struct Files {
    full: Option<(Object, &'static str)>,
    preview: Option<(Object, &'static str)>,
}

impl Read {
    async fn lookup(&self, claim: bool) -> Result<(Source, sqlx::postgres::PgRow), Status> {
        let query = match &self.target {
            Target::Attachment {
                post,
                revision,
                position,
                small,
                digest,
            } => sqlx::query("SELECT * FROM fedis.remote_file($1,$2,$3,$4,$5,$6)")
                .bind(post)
                .bind(revision)
                .bind(position)
                .bind(small)
                .bind(digest.as_ref().map(|d| d.as_slice())),
            Target::Picture { author, source } => {
                sqlx::query("SELECT * FROM fedis.picture_file($1,$2,$3)")
                    .bind(author.as_str())
                    .bind(source.as_str())
            }
        };
        let row = query
            .bind(claim)
            .fetch_optional(&mut *connection(&self.instance).await?)
            .await
            .map_err(|_| BUSY)?
            .ok_or(MISSING)?;
        if let Some(keys) = row.get::<Option<Vec<String>>, _>("discarded") {
            self.discard(keys).await;
        }
        let id = row.get("sid");
        let source = match &self.target {
            Target::Attachment { .. } => Source {
                id,
                author: Url::parse(row.get("author")).map_err(|_| MISSING)?,
                url: Url::parse(row.get("destination")).map_err(|_| MISSING)?,
                reader: row.get("reader"),
                icon: row.get("icon"),
            },
            Target::Picture { author, source } => Source {
                id,
                author: author.clone(),
                url: source.clone(),
                reader: None,
                icon: true,
            },
        };
        if (source.reader.is_some() && source.author.origin() != source.url.origin())
            || !self
                .federation
                .transport
                .permits_media(&source.author, &source.url)
        {
            return Err(MISSING);
        }
        Ok((source, row))
    }

    async fn discard(&self, keys: Vec<String>) {
        if keys.is_empty() {
            return;
        }
        let store = self.store.clone();
        let _ = tokio::task::spawn_blocking(move || {
            for name in keys {
                if name.starts_with('c')
                    && let Some(key) = Key::parse(&name)
                {
                    let _ = store.delete(&key);
                }
            }
        })
        .await;
    }

    pub(super) async fn serve(
        &self,
        service: &Service,
        headers: &HeaderMap,
        head: bool,
    ) -> Result<Response, Status> {
        let mut attempts = 3;
        loop {
            let info = self.resolve(true).await?;
            let tag = format!("\"{}\"", hex::encode(Sha256::digest(info.0.as_bytes())));
            let recheck = || self.resolve(false);
            attempts -= 1;
            match deliver(service, headers, head, tag, info, recheck).await {
                // Newer files can evict this one while it waits for a place.
                // Without access the next resolve ends the loop.
                Err(MISSING) if attempts > 0 => {}
                result => return result,
            }
        }
    }

    async fn resolve(&self, fetch: bool) -> Result<FileInfo, Status> {
        let mut waiting = None;
        loop {
            let (source, row) = self.lookup(false).await?;
            match row.get::<&str, _>("result") {
                "ready" => {
                    return Ok((
                        row.get::<Option<String>, _>("object_key").ok_or(MISSING)?,
                        row.get("byte_count"),
                        row.get("mime"),
                        source.reader.is_none(),
                    ));
                }
                "missing" => return Err(MISSING),
                "busy" => return Err(BUSY),
                _ if !fetch => return Err(MISSING),
                state => {
                    if waiting.is_none() {
                        waiting = Some(self.queue.waiting.try_acquire().map_err(|_| BUSY)?);
                    }
                    if state == "pending" || !self.fetch(&source.url).await? {
                        tokio::time::sleep(POLL).await;
                    }
                }
            }
        }
    }

    /// Take a turn. Another reader may have fetched the file by then.
    /// Return false to wait for that reader or for room in the cache.
    async fn fetch(&self, url: &Url) -> Result<bool, Status> {
        let turn = self.queue.turn(url).await?;
        let read = self.clone();
        // Others wait for the same lease, so finish even if this reader leaves.
        tokio::spawn(timeout(FETCH, async move {
            let (source, row) = read.lookup(true).await?;
            match row.get::<&str, _>("result") {
                "fetch" => {
                    let result = read.download(&source, turn).await;
                    read.finish(row.get("lease"), &result).await?;
                    result.map(|_| true)
                }
                "pending" | "full" => Ok(false),
                _ => Ok(true),
            }
        }))
        .await
        .map_err(|_| BUSY)?
        .map_err(|_| BUSY)?
    }

    async fn current(&self, source: &Source) -> Result<(), Status> {
        let (live, row) = self.lookup(false).await?;
        if live.id != source.id || row.get::<&str, _>("result") != "pending" {
            return Err(MISSING);
        }
        Ok(())
    }

    async fn download(&self, source: &Source, turn: Turn) -> Result<Files, Status> {
        let checked = matches!(self.target, Target::Attachment { .. }).then_some(self);
        let body = transfer(&self.federation, source, checked).await?;
        // The next image can cross the wire while this one is decoded.
        drop(turn.origin);
        let output = normalize(source.icon, &body).await?;
        self.current(source).await?;
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || output.write(&store))
            .await
            .map_err(|_| BUSY)?
            .map_err(|_| BUSY)
    }

    async fn finish(&self, lease: &str, result: &Result<Files, Status>) -> Result<(), Status> {
        let (state, full, preview) = match result {
            Ok(files) => ("ready", files.full.as_ref(), files.preview.as_ref()),
            Err(status) if *status == MISSING => ("missing", None, None),
            Err(_) => ("busy", None, None),
        };
        let key = preview.map(|(p, _)| p.key.as_str());
        let size = preview.map_or(0, |(p, _)| p.bytes as i64);
        let query = match &self.target {
            Target::Attachment {
                post,
                revision,
                position,
                small,
                digest,
            } => sqlx::query_scalar(
                "SELECT fedis.finish_remote_file($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
            )
            .bind(post)
            .bind(revision)
            .bind(position)
            .bind(small)
            .bind(digest.as_ref().map(|d| d.as_slice()))
            .bind(lease)
            .bind(state)
            .bind(full.map(|(f, _)| f.key.as_str()))
            .bind(full.map_or(0, |(f, _)| f.bytes as i64))
            .bind(full.map(|(_, mime)| *mime)),
            Target::Picture { author, source } => {
                sqlx::query_scalar("SELECT fedis.finish_picture($1,$2,$3,$4,$5,$6,$7)")
                    .bind(author.as_str())
                    .bind(source.as_str())
                    .bind(lease)
                    .bind(state)
            }
        };
        let published: bool = query
            .bind(key)
            .bind(size)
            .bind(preview.map(|(_, mime)| *mime))
            .fetch_one(&mut *connection(&self.instance).await?)
            .await
            .map_err(|_| BUSY)?;
        // An unknown commit outcome above must not unlink a live file.
        if !published {
            self.discard(
                full.into_iter()
                    .chain(preview)
                    .map(|(file, _)| file.key.as_str().to_owned())
                    .collect(),
            )
            .await;
            return Err(MISSING);
        }
        Ok(())
    }
}

/// Without a media store every reader fetches the picture, still in turns.
pub(super) async fn uncached(
    federation: &incoming::Service,
    queue: &Queue,
    author: &Url,
    url: &Url,
) -> Result<(Vec<u8>, &'static str), Status> {
    let source = Source {
        id: Vec::new(),
        author: author.clone(),
        url: url.clone(),
        reader: None,
        icon: true,
    };
    let _waiting = queue.waiting.try_acquire().map_err(|_| BUSY)?;
    let turn = queue.turn(url).await?;
    let body = transfer(federation, &source, None).await?;
    drop(turn.origin);
    normalize(true, &body).await?.preview.ok_or(BUSY)
}

/// Fetch a picture, or an attachment while its reader still has access.
async fn transfer(
    federation: &incoming::Service,
    source: &Source,
    attachment: Option<&Read>,
) -> Result<Bytes, Status> {
    let transport = &federation.transport;
    let signer = match &source.reader {
        Some(actor) => Some(federation.load_signer(actor).await?),
        None => None,
    };
    let patience = Instant::now() + WAIT;
    let response = loop {
        let result = match attachment {
            None => transport.profile_image(&source.author, &source.url).await,
            Some(read) => {
                let request = match signer.clone() {
                    Some(signer) => outbound::Request::SignedGet { signer },
                    None => outbound::Request::Get {
                        accept: header::HeaderValue::from_static("*/*"),
                    },
                };
                transport
                    .send_checked(
                        &source.author,
                        Operation::Media,
                        &source.url,
                        request,
                        || async {
                            read.current(source)
                                .await
                                .map_err(|_| outbound::Error::Denied)
                        },
                    )
                    .await
            }
        };
        match result {
            // Deliveries and lookups share the only connection to an origin.
            Err(outbound::Error::Busy) if Instant::now() < patience => {
                tokio::time::sleep(Duration::from_millis(100)).await
            }
            result => break result,
        }
    }
    .map_err(|e| match e {
        outbound::Error::Denied
        | outbound::Error::Redirect
        | outbound::Error::TooLarge
        | outbound::Error::Encoding => MISSING,
        _ => BUSY,
    })?;
    match response.status() {
        Status::OK => Ok(response.into_body()),
        Status::TOO_MANY_REQUESTS => Err(BUSY),
        status if status.is_server_error() => Err(BUSY),
        _ => Err(MISSING),
    }
}

struct Output {
    full: Option<(Vec<u8>, &'static str)>,
    preview: Option<(Vec<u8>, &'static str)>,
}

impl Output {
    fn write(self, store: &Store) -> io::Result<Files> {
        let save = |(bytes, mime): (Vec<u8>, _)| {
            store
                .write(Storage::Cache, bytes.as_slice(), bytes.len() as u64)
                .map(|file| (file, mime))
        };
        let full = self.full.map(save).transpose()?;
        match self.preview.map(save).transpose() {
            Ok(preview) => Ok(Files { full, preview }),
            Err(error) => {
                if let Some((file, _)) = full {
                    let _ = store.delete(&file.key);
                }
                Err(error)
            }
        }
    }
}

#[cfg(test)]
pub(crate) static DECODES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

async fn normalize(icon: bool, input: &[u8]) -> Result<Output, Status> {
    #[cfg(test)]
    DECODES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    #[cfg(not(test))]
    let exe = std::env::current_exe().map_err(|_| BUSY)?;
    #[cfg(test)]
    let exe = std::path::PathBuf::from("target/debug/fedis")
        .canonicalize()
        .map_err(|_| BUSY)?;
    let failure = |e| match e {
        images::Failure::Invalid => MISSING,
        images::Failure::Unavailable => BUSY,
    };
    if !icon && video::candidate(input) {
        let clip = video::convert(&exe, input).await.map_err(failure)?;
        Ok(Output {
            full: Some((clip.full.bytes, clip.full.mime)),
            preview: Some((clip.preview.bytes, clip.preview.mime)),
        })
    } else if !icon && input.starts_with(b"RIFF") {
        let (wav, _) = images::wav(&exe, input).await.map_err(failure)?;
        Ok(Output {
            full: Some((wav, "audio/wav")),
            preview: None,
        })
    } else {
        let images = images::normalize(&exe, input).await.map_err(failure)?;
        Ok(Output {
            full: (!icon).then_some((images.full.bytes, images.full.mime)),
            preview: Some((images.preview.bytes, images.preview.mime)),
        })
    }
}
