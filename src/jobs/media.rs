use super::Lease;
use crate::media::{
    Key, Object, Storage, Store, UPLOAD_LIMIT,
    images::{Failure, Still, normalize, wav},
    video,
};
use sqlx::PgPool;
use std::{io::Read, sync::Arc};

struct File {
    object: Object,
    mime: &'static str,
    dimensions: Option<(i32, i32)>,
    millis: Option<i64>,
}

fn save(store: &Store, image: Still) -> std::io::Result<File> {
    Ok(File {
        object: store.write(
            Storage::Durable,
            image.bytes.as_slice(),
            image.bytes.len() as u64,
        )?,
        mime: image.mime,
        dimensions: Some((image.width as i32, image.height as i32)),
        millis: None,
    })
}

async fn read(store: Arc<Store>, source: String, size: i64) -> Result<Vec<u8>, Failure> {
    let reader = store.clone();
    tokio::task::spawn_blocking(move || {
        let key = Key::parse(&source)?;
        let mut bytes = Vec::new();
        if !(1..=UPLOAD_LIMIT as i64).contains(&size) {
            return None;
        }
        reader
            .read(&key, 0, size as u64)
            .ok()?
            .read_to_end(&mut bytes)
            .ok()?;
        (bytes.len() == size as usize).then_some(bytes)
    })
    .await
    .ok()
    .flatten()
    .ok_or(Failure::Unavailable)
}

enum Full {
    Image(Still),
    Audio(Vec<u8>, i64),
    Video(video::VideoBytes, i64),
}

async fn process(
    store: Arc<Store>,
    draft: &Input,
) -> Result<(Vec<File>, Option<&'static str>), Failure> {
    let input = read(store.clone(), draft.1.clone(), draft.2).await?;
    let executable = std::env::current_exe().map_err(|_| Failure::Unavailable)?;
    let mut kind = None;
    let (full, mut preview) = if video::candidate(&input) {
        let clip = video::convert(&executable, &input).await?;
        kind = Some(clip.kind);
        (Full::Video(clip.full, clip.millis), Some(clip.preview))
    } else if input.starts_with(b"RIFF") {
        let (bytes, ms) = wav(&executable, &input).await?;
        (Full::Audio(bytes, ms), None)
    } else {
        let images = normalize(&executable, &input).await?;
        (Full::Image(images.full), Some(images.preview))
    };
    if !matches!(full, Full::Image(_))
        && let (Some(key), Some(size)) = (&draft.3, draft.4)
    {
        let thumb = read(store.clone(), key.clone(), size).await?;
        preview = Some(normalize(&executable, &thumb).await?.preview);
    }
    tokio::task::spawn_blocking(move || {
        let full = match full {
            Full::Image(image) => save(&store, image).ok()?,
            Full::Video(clip, ms) => File {
                object: store
                    .write(Storage::Durable, clip.bytes.as_slice(), UPLOAD_LIMIT)
                    .ok()?,
                mime: clip.mime,
                dimensions: Some((clip.width as i32, clip.height as i32)),
                millis: Some(ms),
            },
            Full::Audio(bytes, ms) => File {
                object: store
                    .write(Storage::Durable, bytes.as_slice(), UPLOAD_LIMIT)
                    .ok()?,
                mime: "audio/wav",
                dimensions: None,
                millis: Some(ms),
            },
        };
        match preview.map(|image| save(&store, image)).transpose() {
            Ok(preview) => Some((std::iter::once(full).chain(preview).collect(), kind)),
            Err(_) => {
                let _ = store.delete(&full.object.key);
                None
            }
        }
    })
    .await
    .ok()
    .flatten()
    .ok_or(Failure::Unavailable)
}

type Input = (i64, String, i64, Option<String>, Option<i64>);

pub(super) async fn run(
    job: Lease,
    pool: &PgPool,
    domain: &str,
    store: Arc<Store>,
) -> Result<(), sqlx::Error> {
    let input: Option<Input> = {
        let mut conn = pool.acquire().await?;
        crate::database::check_session(&mut conn, domain)
            .await
            .map_err(|e| sqlx::Error::Protocol(e.into()))?;
        sqlx::query_as("SELECT * FROM fedis.media_input($1,$2)")
            .bind(job.id)
            .bind(job.generation)
            .fetch_optional(&mut *conn)
            .await?
    };
    let mut video_kind = None;
    let files = if let Some(draft) = &input {
        match process(store.clone(), draft).await {
            Ok((files, kind)) => {
                video_kind = kind;
                Some(files)
            }
            Err(Failure::Invalid) => None,
            Err(Failure::Unavailable) => {
                job.finish(pool, domain, async |_| Ok(Some(30))).await?;
                return Ok(());
            }
        }
    } else {
        None
    };
    let mut outcome = String::new();
    let committed = job
        .finish(pool, domain, async |tx| {
            let mut query = sqlx::query_scalar(
                "SELECT fedis.publish_media($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17)",
            )
            .bind(job.id)
            .bind(job.generation)
            .bind(input.as_ref().map(|i| i.0))
            .bind(input.as_ref().map(|i| &i.1));
            for index in 0..2 {
                let file = files.as_ref().and_then(|pair| pair.get(index));
                query = query
                    .bind(file.map(|f| f.object.key.as_str()))
                    .bind(file.map(|f| f.object.bytes as i64))
                    .bind(file.and_then(|f| f.dimensions.map(|d| d.0)))
                    .bind(file.and_then(|f| f.dimensions.map(|d| d.1)));
            }
            outcome = query
                .bind(input.as_ref().and_then(|i| i.3.as_deref()))
                .bind(files.as_ref().and_then(|f| f[0].millis))
                .bind(video_kind)
                .bind(files.as_ref().map(|f| f[0].mime))
                .bind(files.as_ref().and_then(|f| f.get(1)).map(|f| f.mime))
                .fetch_one(&mut **tx)
                .await?;
            Ok((outcome == "changed").then_some(1))
        })
        .await?;
    // Unknown commit outcomes returned early above. Never unlink possibly live files.
    let _ = tokio::task::spawn_blocking(move || {
        if (!committed || outcome != "ready")
            && let Some(files) = files
        {
            for file in files {
                let _ = store.delete(&file.object.key);
            }
        }
        if committed
            && matches!(outcome.as_str(), "ready" | "failed")
            && let Some((_, source, _, thumb, _)) = input
        {
            for key in [Some(source), thumb].into_iter().flatten() {
                if let Some(key) = Key::parse(&key) {
                    let _ = store.delete(&key);
                }
            }
        }
    })
    .await;
    Ok(())
}

#[derive(Default)]
pub(super) struct Cleanup {
    next: Option<std::time::Instant>,
    cursor: Option<crate::media::Cursor>,
}

impl Cleanup {
    pub(super) fn due(&self) -> bool {
        self.next.is_none_or(|t| std::time::Instant::now() >= t)
    }

    pub(super) async fn run(
        &mut self,
        pool: &PgPool,
        domain: &str,
        store: Arc<Store>,
    ) -> Result<(), sqlx::Error> {
        self.next = Some(std::time::Instant::now() + std::time::Duration::from_secs(10));
        let cursor = self.cursor.take();
        let reader = store.clone();
        let (cursor, candidates) = tokio::task::spawn_blocking(move || reader.scan(cursor))
            .await
            .map_err(std::io::Error::other)??;
        self.cursor = cursor;
        let mut conn = pool.acquire().await?;
        crate::database::check_session(&mut conn, domain)
            .await
            .map_err(|e| sqlx::Error::Protocol(e.into()))?;
        let mut keys: Vec<String> = sqlx::query_scalar("SELECT fedis.media_orphans($1)")
            .bind(candidates)
            .fetch_all(&mut *conn)
            .await?;
        // Wait for autocommit before unlink. An interrupted or failed
        // unlink will be picked up again by a subsequent directory pass.
        keys.extend(
            sqlx::query_scalar::<_, String>("SELECT fedis.retire_media()")
                .fetch_all(&mut *conn)
                .await?,
        );
        drop(conn);
        tokio::task::spawn_blocking(move || {
            let mut result = Ok(());
            for value in keys {
                if let Some(key) = Key::parse(&value)
                    && let Err(error) = store.delete(&key)
                {
                    result = Err(error);
                }
            }
            result
        })
        .await
        .map_err(std::io::Error::other)??;
        Ok(())
    }
}
