//! On-demand work runs in the bounded HTTP transfer slot. The database lease
//! coalesces misses across processes without keeping a connection while idle.
use super::*;
use crate::{domain_policy::Operation, incoming, media::video, outbound};
use sqlx::Row;
use url::Url;

pub(super) struct Read<'a> {
    pub instance: &'a Instance,
    pub federation: &'a incoming::Service,
    pub store: &'a Arc<Store>,
    pub post: i64,
    pub revision: i64,
    pub position: i32,
    pub small: bool,
    pub digest: Option<&'a [u8]>,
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
    preview: Option<Object>,
}

impl Read<'_> {
    async fn lookup(&self, claim: bool) -> Result<(Source, sqlx::postgres::PgRow), Status> {
        let row = sqlx::query("SELECT * FROM fedis.remote_file($1,$2,$3,$4,$5,$6)")
            .bind(self.post)
            .bind(self.revision)
            .bind(self.position)
            .bind(self.small)
            .bind(self.digest)
            .bind(claim)
            .fetch_optional(&mut *connection(self.instance).await?)
            .await
            .map_err(|_| BUSY)?
            .ok_or(MISSING)?;
        if let Some(keys) = row.get::<Option<Vec<String>>, _>("discarded") {
            self.discard(keys).await;
        }
        let source = Source {
            id: row.get("sid"),
            author: Url::parse(row.get("author")).map_err(|_| MISSING)?,
            url: Url::parse(row.get("destination")).map_err(|_| MISSING)?,
            reader: row.get("reader"),
            icon: row.get("icon"),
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

    pub(super) async fn resolve(&self, fetch: bool) -> Result<FileInfo, Status> {
        let mut claim = false;
        loop {
            let (source, row) = self.lookup(claim).await?;
            match row.get::<&str, _>("result") {
                "ready" => {
                    return Ok((
                        row.get::<Option<String>, _>("object_key").ok_or(MISSING)?,
                        row.get("byte_count"),
                        row.get("mime"),
                    ));
                }
                "missing" => return Err(MISSING),
                _ if !fetch => return Err(MISSING),
                "pending" => {
                    claim = false;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                "miss" => claim = true,
                "fetch" => {
                    claim = false;
                    let result = self.download(&source).await;
                    self.finish(row.get("lease"), &result).await?;
                    result?;
                }
                _ => return Err(BUSY),
            }
        }
    }

    async fn current(&self, source: &Source) -> Result<(), Status> {
        let (live, row) = self.lookup(false).await?;
        if live.id != source.id || row.get::<&str, _>("result") != "pending" {
            return Err(MISSING);
        }
        Ok(())
    }

    async fn download(&self, source: &Source) -> Result<Files, Status> {
        let request = match &source.reader {
            Some(actor) => outbound::Request::SignedGet {
                signer: self.federation.sign_media_as(actor).await?,
            },
            None => outbound::Request::Get {
                accept: header::HeaderValue::from_static("*/*"),
            },
        };
        let response = self
            .federation
            .transport
            .send_checked(
                &source.author,
                Operation::Media,
                &source.url,
                request,
                || async {
                    self.current(source)
                        .await
                        .map_err(|_| outbound::Error::Denied)
                },
            )
            .await
            .map_err(|e| match e {
                outbound::Error::Denied
                | outbound::Error::Redirect
                | outbound::Error::TooLarge
                | outbound::Error::Encoding => MISSING,
                _ => BUSY,
            })?;
        match response.status() {
            Status::OK => (),
            Status::TOO_MANY_REQUESTS => return Err(BUSY),
            status if status.is_server_error() => return Err(BUSY),
            _ => return Err(MISSING),
        }
        let output = normalize(source.icon, response.body()).await?;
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
        let published: bool = sqlx::query_scalar(
            "SELECT fedis.finish_remote_file($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
        )
        .bind(self.post)
        .bind(self.revision)
        .bind(self.position)
        .bind(self.small)
        .bind(self.digest)
        .bind(lease)
        .bind(state)
        .bind(full.map(|(f, _)| f.key.as_str()))
        .bind(full.map_or(0, |(f, _)| f.bytes as i64))
        .bind(full.map(|(_, mime)| *mime))
        .bind(preview.map(|p| p.key.as_str()))
        .bind(preview.map_or(0, |p| p.bytes as i64))
        .fetch_one(&mut *connection(self.instance).await?)
        .await
        .map_err(|_| BUSY)?;
        // An unknown commit outcome above must not unlink a live file.
        if !published {
            self.discard(
                full.map(|(f, _)| f)
                    .into_iter()
                    .chain(preview)
                    .map(|file| file.key.as_str().to_owned())
                    .collect(),
            )
            .await;
            return Err(MISSING);
        }
        Ok(())
    }
}

struct Output {
    full: Option<(Vec<u8>, &'static str)>,
    preview: Option<Vec<u8>>,
}

impl Output {
    fn write(self, store: &Store) -> io::Result<Files> {
        let save =
            |bytes: Vec<u8>| store.write(Storage::Cache, bytes.as_slice(), bytes.len() as u64);
        let full = self
            .full
            .map(|(bytes, mime)| save(bytes).map(|file| (file, mime)))
            .transpose()?;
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

async fn normalize(icon: bool, input: &[u8]) -> Result<Output, Status> {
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
        let mime = if clip.kind == "gifv" {
            "image/gif"
        } else {
            "video/x-yuv4mpeg"
        };
        Ok(Output {
            full: Some((clip.full.bytes, mime)),
            preview: Some(clip.preview.bytes),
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
            full: (!icon).then_some((images.full.bytes, "image/png")),
            preview: Some(images.preview.bytes),
        })
    }
}
