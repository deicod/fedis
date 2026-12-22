pub(super) mod files;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use crate::media::images;
use crate::{
    Instance, database,
    media::{Key, Object, Storage, Store},
    statuses::error,
    verification,
};
use axum::{
    Extension, Json,
    body::{Body, Bytes},
    extract::{Path, State},
    http::{HeaderMap, StatusCode as Status, header},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use multer::{Constraints, Multipart, SizeLimit};
use serde_json::json;
use std::{
    io::{self, Read},
    sync::Arc,
    time::Duration,
};
use tokio::{
    runtime::Handle,
    sync::Semaphore,
    time::{Instant, timeout, timeout_at},
};

const MAX: u64 = crate::media::UPLOAD_LIMIT;
const WIRE_MAX: u64 = MAX + 65536;
const INVALID: Status = Status::UNPROCESSABLE_ENTITY;
const BUSY: Status = Status::SERVICE_UNAVAILABLE;
const LARGE: Status = Status::PAYLOAD_TOO_LARGE;

#[derive(Clone)]
pub(super) struct Service {
    store: Option<Arc<Store>>,
    slots: Arc<Semaphore>,
}

pub(crate) fn configured_store() -> io::Result<Option<Arc<Store>>> {
    if let Some(path) = std::env::var_os("FEDIS_MEDIA_S3_CONFIG") {
        if std::env::var_os("FEDIS_MEDIA_ROOT").is_some() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        return Store::s3(path.as_ref()).map(Arc::new).map(Some);
    }
    std::env::var_os("FEDIS_MEDIA_ROOT")
        .map(|path| Store::open(path.as_ref()).map(Arc::new))
        .transpose()
}
impl Service {
    pub fn configuration(&self, mut config: serde_json::Value) -> serde_json::Value {
        if self.store.is_some() {
            config["media_attachments"] = crate::media::limits();
        }
        config
    }

    pub fn new(store: Option<Arc<Store>>) -> Self {
        Self {
            store,
            slots: Arc::new(Semaphore::new(4)),
        }
    }
}

pub(super) async fn create(
    State(instance): State<Instance>,
    Extension(service): Extension<Service>,
    uri: axum::http::Uri,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, Response> {
    let profile =
        verification::profile(&instance, headers.clone(), &["write", "write:media"]).await?;
    transfer(
        instance,
        service,
        profile.digest,
        headers,
        body,
        if uri.path() == "/api/v1/media" {
            Action::Wait
        } else {
            Action::Create
        },
    )
    .await
}

#[derive(Clone, Copy)]
enum Action {
    Create,
    Wait,
    Update { id: i64, version: i64, ready: bool },
}

pub(super) async fn delete(
    State(instance): State<Instance>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let profile = verification::profile(&instance, headers, &["write", "write:media"]).await?;
    let id = id.parse::<i64>().map_err(|_| error(Status::NOT_FOUND))?;
    sqlx::query("SELECT fedis.edit_media($1,$2,true)")
        .bind(profile.digest.as_slice())
        .bind(id)
        .execute(&mut *connection(&instance).await.map_err(error)?)
        .await
        .map_err(|e| error(database_error(e)))?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(json!({})),
    )
        .into_response())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Metadata {
    description: Option<String>,
    focus: Option<String>,
}

pub(super) async fn update(
    State(instance): State<Instance>,
    Extension(service): Extension<Service>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, Response> {
    let profile =
        verification::profile(&instance, headers.clone(), &["write", "write:media"]).await?;
    let id = id.parse::<i64>().map_err(|_| error(Status::NOT_FOUND))?;
    let digest = profile.digest;
    let row = lookup(&instance, &digest, id).await?;
    if row.0 == "failed" {
        return Err(error(INVALID));
    }
    let action = Action::Update {
        id,
        version: row.1,
        ready: row.0 == "ready",
    };
    let ty = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .unwrap_or("");
    if matches!(ty, "application/json" | "application/x-www-form-urlencoded")
        && headers.get_all(header::CONTENT_TYPE).iter().count() == 1
    {
        let _slot = service.slots.try_acquire().map_err(|_| error(BUSY))?;
        let data = timeout(Duration::from_secs(10), axum::body::to_bytes(body, 32768))
            .await
            .map_err(|_| error(Status::REQUEST_TIMEOUT))?
            .map_err(|_| error(LARGE))?;
        let meta: Metadata = if ty == "application/json" {
            serde_json::from_slice(&data).map_err(|_| error(INVALID))?
        } else {
            let mut fields = serde_json::Map::new();
            for (key, value) in url::form_urlencoded::parse(&data) {
                if fields.insert(key.into_owned(), json!(value)).is_some() {
                    return Err(error(INVALID));
                }
            }
            serde_json::from_value(fields.into()).map_err(|_| error(INVALID))?
        };
        let mut draft = Draft::default();
        if let Some(text) = meta.description {
            draft.description = Some(description(&text).map_err(error)?)
        }
        if let Some(text) = meta.focus {
            draft.focus = Some(focus(&text).map_err(error)?)
        }
        draft
            .edit(&instance, &digest, id, row.1, None)
            .await
            .map_err(error)?;
        return response(&instance, &digest, id).await;
    }
    transfer(instance, service, digest, headers, body, action).await
}

async fn transfer(
    instance: Instance,
    service: Service,
    digest: [u8; 32],
    headers: HeaderMap,
    body: Body,
    action: Action,
) -> Result<Response, Response> {
    let store = service.store.ok_or_else(|| error(BUSY))?;
    let boundary = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| multer::parse_boundary(v).ok())
        .filter(|s| {
            (1..=70).contains(&s.len()) && headers.get_all(header::CONTENT_TYPE).iter().count() == 1
        })
        .ok_or_else(|| error(Status::BAD_REQUEST))?;
    let slot = service.slots.try_acquire_owned().map_err(|_| error(BUSY))?;
    // Own cleanup even if the request future is dropped on disconnect.
    tokio::spawn(async move {
        let _slot = slot;
        let (id, pending) = upload(&instance, store, digest, body, boundary, action)
            .await
            .map_err(error)?;
        let Some(pending) = pending else {
            return response(&instance, &digest, id).await;
        };
        if matches!(action, Action::Wait) {
            let mut shutdown = instance.shutdown.clone();
            let wait = async {
                loop {
                    tokio::select! {
                        _=shutdown.changed()=>return Ok(pending_response(id,&pending)),
                        _=tokio::time::sleep(Duration::from_millis(150))=>{}
                    }
                    let result = response(&instance, &digest, id).await?;
                    if result.status() != Status::PARTIAL_CONTENT {
                        return Ok(result);
                    }
                }
            };
            if let Ok(result) = timeout(Duration::from_secs(4), wait).await {
                return result;
            }
        }
        Ok(pending_response(id, &pending))
    })
    .await
    .map_err(|_| error(BUSY))?
}

fn database_error(e: sqlx::Error) -> Status {
    match e.as_database_error().and_then(|e| e.code()).as_deref() {
        Some("42501") => Status::FORBIDDEN,
        Some("P0002") => Status::NOT_FOUND,
        Some("22023") => INVALID,
        Some("40001") => Status::CONFLICT,
        _ => BUSY,
    }
}

async fn connection(
    instance: &Instance,
) -> Result<sqlx::pool::PoolConnection<sqlx::Postgres>, Status> {
    let mut conn = instance.pool.acquire().await.map_err(database_error)?;
    database::check_session(&mut conn, &instance.domain)
        .await
        .map_err(|_| BUSY)?;
    Ok(conn)
}

async fn upload(
    instance: &Instance,
    store: Arc<Store>,
    digest: [u8; 32],
    body: Body,
    boundary: String,
    action: Action,
) -> Result<(i64, Option<Draft>), Status> {
    let ticket = timeout(Duration::from_secs(3), async {
        sqlx::query_scalar::<_, Option<String>>("SELECT fedis.reserve_media($1)")
            .bind(digest.as_slice())
            .fetch_one(&mut *connection(instance).await?)
            .await
            .map_err(database_error)?
            .ok_or(Status::INSUFFICIENT_STORAGE)
    })
    .await
    .map_err(|_| BUSY)??;
    let writer = store.clone();
    let mut shutdown = instance.shutdown.clone();
    let (draft, received) = tokio::task::spawn_blocking(move || {
        let mut draft = Draft::default();
        let mut transfer = Transfer {
            deadline: Instant::now() + Duration::from_secs(60),
            shutdown: &mut shutdown,
        };
        let result = transfer.receive(&writer, body, boundary, &mut draft, action);
        (draft, result)
    })
    .await
    .map_err(|_| BUSY)?;
    let result = match received {
        Ok(()) => timeout(Duration::from_secs(3), async {
            if let Action::Update { id, version, .. } = action {
                let previous = draft
                    .edit(instance, &digest, id, version, Some(&ticket))
                    .await?;
                Ok((id, previous))
            } else {
                draft
                    .commit(instance, &digest, &ticket)
                    .await
                    .map(|id| (id, None))
            }
        })
        .await
        .unwrap_or(Err(BUSY)),
        Err(status) => Err(status),
    };
    let status = match result {
        Err(status) => status,
        Ok((id, previous)) => {
            // Durable previews must pass the backup and evidence checks.
            if let Some(key) = previous
                .filter(|s| s.starts_with('s'))
                .and_then(|s| Key::parse(&s))
            {
                let _ = tokio::task::spawn_blocking(move || store.delete(&key)).await;
            }
            return Ok((
                id,
                (!matches!(action, Action::Update { .. })).then_some(draft),
            ));
        }
    };
    // A lost commit acknowledgement must never delete referenced files.
    let cancelled = timeout(Duration::from_secs(3), async {
        sqlx::query_scalar::<_, bool>("SELECT fedis.cancel_media($1)")
            .bind(ticket)
            .fetch_one(&mut *connection(instance).await?)
            .await
            .map_err(database_error)
    })
    .await;
    if matches!(cancelled, Ok(Ok(true))) {
        tokio::task::spawn_blocking(move || {
            for object in [draft.file, draft.thumbnail].into_iter().flatten() {
                let _ = store.delete(&object.key);
            }
        })
        .await
        .map_err(|_| BUSY)?;
    }
    Err(status)
}

#[derive(Default)]
struct Draft {
    file: Option<Object>,
    thumbnail: Option<Object>,
    dimensions: Option<(i32, i32)>,
    description: Option<String>,
    focus: Option<(f64, f64)>,
}

impl Draft {
    async fn edit(
        &self,
        instance: &Instance,
        digest: &[u8],
        id: i64,
        version: i64,
        ticket: Option<&str>,
    ) -> Result<Option<String>, Status> {
        let thumb = self.thumbnail.as_ref();
        sqlx::query_scalar("SELECT fedis.edit_media($1,$2,false,$3,$4,$5,$6,$7,$8,$9,$10,$11)")
            .bind(digest)
            .bind(id)
            .bind(&self.description)
            .bind(self.focus.map(|p| p.0))
            .bind(self.focus.map(|p| p.1))
            .bind(ticket)
            .bind(thumb.map(|o| o.key.as_str()))
            .bind(thumb.map(|o| o.bytes as i64))
            .bind(self.dimensions.map(|d| d.0))
            .bind(self.dimensions.map(|d| d.1))
            .bind(version)
            .fetch_one(&mut *connection(instance).await?)
            .await
            .map_err(database_error)
    }

    async fn commit(
        &self,
        instance: &Instance,
        digest: &[u8],
        ticket: &str,
    ) -> Result<i64, Status> {
        let file = self.file.as_ref().ok_or(INVALID)?;
        let thumb = self.thumbnail.as_ref();
        let id: i64 = sqlx::query_scalar("SELECT fedis.accept_media($1,$2,$3,$4,$5,$6,$7,$8,$9)")
            .bind(digest)
            .bind(ticket)
            .bind(file.key.as_str())
            .bind(file.bytes as i64)
            .bind(thumb.map(|o| o.key.as_str()))
            .bind(thumb.map(|o| o.bytes as i64))
            .bind(&self.description)
            .bind(self.focus.map(|p| p.0))
            .bind(self.focus.map(|p| p.1))
            .fetch_one(&mut *connection(instance).await?)
            .await
            .map_err(database_error)?;
        Ok(id)
    }
}

fn pending_response(id: i64, draft: &Draft) -> Response {
    let meta = draft.focus.map(|(x, y)| json!({"focus":{"x":x,"y":y}}));
    let pending = json!({
        "id": id.to_string(), "type": "unknown", "url": null, "preview_url": null,
        "remote_url": null, "preview_remote_url": null, "text_url": null,
        "meta": meta, "description": draft.description, "blurhash": null
    });
    (
        Status::ACCEPTED,
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(pending),
    )
        .into_response()
}

pub(crate) fn description(text: &str) -> Result<String, Status> {
    if text.contains('\0') || text.chars().count() > crate::media::DESCRIPTION_LIMIT {
        return Err(INVALID);
    }
    Ok(text.to_owned())
}
pub(crate) fn focus(text: &str) -> Result<(f64, f64), Status> {
    if text.len() > 128 {
        return Err(INVALID);
    }
    let (x, y) = text.split_once(',').ok_or(INVALID)?;
    let coordinate = |s: &str| {
        s.trim()
            .parse::<f64>()
            .ok()
            .filter(|v| (-1.0..=1.0).contains(v))
            .ok_or(INVALID)
    };
    Ok((coordinate(x)?, coordinate(y)?))
}

struct Transfer<'a> {
    deadline: Instant,
    shutdown: &'a mut tokio::sync::watch::Receiver<()>,
}

impl Transfer<'_> {
    fn wait<T>(&mut self, f: impl Future<Output = Result<T, multer::Error>>) -> Result<T, Status> {
        if Instant::now() >= self.deadline {
            return Err(Status::REQUEST_TIMEOUT);
        }
        let result = Handle::current().block_on(async {
            tokio::select! {
                _ = self.shutdown.changed() => Err(BUSY),
                result = timeout_at(self.deadline, f) => result.map_err(|_| Status::REQUEST_TIMEOUT)
            }
        })?;
        result.map_err(|e| match e {
            multer::Error::StreamSizeExceeded { .. } | multer::Error::FieldSizeExceeded { .. } => {
                LARGE
            }
            multer::Error::StreamReadFailed(e)
                if e.downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::StorageFull) =>
            {
                LARGE
            }
            _ => INVALID,
        })
    }

    fn receive(
        &mut self,
        store: &Store,
        body: Body,
        boundary: String,
        draft: &mut Draft,
        action: Action,
    ) -> Result<(), Status> {
        let limits = SizeLimit::new()
            .for_field("description", 6000)
            .for_field("focus", 128);
        let mut remaining = MAX;
        let mut wire = WIRE_MAX;
        let stream = body.into_data_stream().fuse().map(|item| {
            let data = item.map_err(|_| io::ErrorKind::UnexpectedEof)?;
            wire = wire
                .checked_sub(data.len() as u64)
                .ok_or(io::ErrorKind::StorageFull)?;
            Ok::<_, io::Error>(data)
        });
        tokio::pin!(stream);
        let mut form = Multipart::with_constraints(
            &mut stream,
            boundary,
            Constraints::new().size_limit(limits),
        );
        while let Some(field) = self.wait(form.next_field())? {
            match field.name() {
                Some("description") if draft.description.is_none() => {
                    let data = self.wait(field.bytes())?;
                    let text = std::str::from_utf8(&data).map_err(|_| INVALID)?;
                    draft.description = Some(description(text)?);
                }
                Some("focus") if draft.focus.is_none() => {
                    let data = self.wait(field.bytes())?;
                    draft.focus = Some(focus(std::str::from_utf8(&data).map_err(|_| INVALID)?)?);
                }
                Some("thumbnail")
                    if matches!(action, Action::Update { ready: true, .. })
                        && draft.thumbnail.is_none() =>
                {
                    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
                    return Err(BUSY);
                    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
                    {
                        let data = self.wait(field.bytes())?;
                        if data.len() > MAX as usize {
                            return Err(LARGE);
                        }
                        let exe = std::env::current_exe().map_err(|_| BUSY)?;
                        let png = Handle::current()
                            .block_on(images::normalize(&exe, &data))
                            .map_err(|e| match e {
                                images::Failure::Invalid => INVALID,
                                images::Failure::Unavailable => BUSY,
                            })?
                            .preview;
                        draft.dimensions = Some((png.width as i32, png.height as i32));
                        draft.thumbnail = Some(
                            store
                                .write(Storage::Durable, png.bytes.as_slice(), MAX)
                                .map_err(|_| BUSY)?,
                        );
                    }
                }
                name => {
                    let target = match name {
                        Some("file")
                            if !matches!(action, Action::Update { .. }) && draft.file.is_none() =>
                        {
                            &mut draft.file
                        }
                        Some("thumbnail") if draft.thumbnail.is_none() => &mut draft.thumbnail,
                        _ => return Err(INVALID),
                    };
                    let mut reader = FieldReader {
                        transfer: self,
                        field,
                        chunk: Bytes::new(),
                        failure: None,
                    };
                    let object = store
                        .write(Storage::Staging, &mut reader, remaining)
                        .map_err(|e| {
                            reader.failure.unwrap_or(match e.kind() {
                                io::ErrorKind::StorageFull => LARGE,
                                io::ErrorKind::UnexpectedEof => INVALID,
                                _ => BUSY,
                            })
                        })?;
                    remaining -= object.bytes;
                    *target = Some(object);
                }
            }
        }
        drop(form);
        // The multipart terminator may precede the end of HTTP framing.
        self.wait(async {
            while let Some(item) = stream.next().await {
                item.map_err(|e| multer::Error::StreamReadFailed(Box::new(e)))?;
            }
            Ok(())
        })
    }
}

struct FieldReader<'a, 'b, 'c> {
    transfer: &'a mut Transfer<'b>,
    field: multer::Field<'c>,
    chunk: Bytes,
    failure: Option<Status>,
}

impl Read for FieldReader<'_, '_, '_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.chunk.is_empty() {
            match self.transfer.wait(self.field.chunk()) {
                Ok(Some(chunk)) => self.chunk = chunk,
                Ok(None) => return Ok(0),
                Err(status) => {
                    self.failure = Some(status);
                    return Err(io::ErrorKind::InvalidData.into());
                }
            }
        }
        let count = out.len().min(self.chunk.len());
        out[..count].copy_from_slice(&self.chunk.split_to(count));
        Ok(count)
    }
}

type StatusRow = (
    String,
    i64,
    Option<String>,
    Option<f64>,
    Option<f64>,
    Option<i32>,
    Option<i32>,
    Option<i32>,
    Option<i32>,
    String,
    Option<i64>,
);

pub(super) async fn poll(
    State(instance): State<Instance>,
    axum::extract::Path(id): axum::extract::Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let profile = verification::profile(&instance, headers, &["write", "write:media"]).await?;
    let id = id.parse::<i64>().map_err(|_| error(Status::NOT_FOUND))?;
    response(&instance, &profile.digest, id).await
}

async fn lookup(instance: &Instance, digest: &[u8], id: i64) -> Result<StatusRow, Response> {
    sqlx::query_as("SELECT * FROM fedis.poll_media($1,$2)")
        .bind(digest)
        .bind(id)
        .fetch_optional(&mut *connection(instance).await.map_err(error)?)
        .await
        .map_err(|e| error(database_error(e)))?
        .ok_or_else(|| error(Status::NOT_FOUND))
}

async fn response(instance: &Instance, digest: &[u8], id: i64) -> Result<Response, Response> {
    let (state, version, description, x, y, w, h, pw, ph, kind, millis) =
        lookup(instance, digest, id).await?;
    let mut meta = x
        .zip(y)
        .map(|(x, y)| json!({"focus":{"x":x,"y":y}}))
        .unwrap_or_default();
    let base = format!("https://{}/media/{id}/{version}", instance.domain);
    let (status, kind, url, preview) = match state.as_str() {
        "processing" => (Status::PARTIAL_CONTENT, "unknown", None, None),
        "ready" => {
            meta["original"] = match millis {
                Some(ms) if w.is_some() => {
                    json!({"width":w,"height":h,"duration":ms as f64/1000.0})
                }
                Some(ms) => json!({"duration":ms as f64/1000.0}),
                None => json!({"width":w,"height":h}),
            };
            if pw.is_some() {
                meta["small"] = json!({"width":pw,"height":ph});
            }
            (
                Status::OK,
                kind.as_str(),
                Some(format!("{base}/full")),
                pw.map(|_| format!("{base}/preview")),
            )
        }
        _ => return Err(error(INVALID)),
    };
    Ok((
        status,
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(json!({
            "id":id.to_string(),"type":kind,"url":url,"preview_url":preview,
            "remote_url":null,"preview_remote_url":null,"text_url":null,
            "meta":meta,"description":description,"blurhash":null
        })),
    )
        .into_response())
}
