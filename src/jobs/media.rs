use super::Lease;
use crate::media::{
    Key, Object, Storage, Store, UPLOAD_LIMIT,
    images::{Failure, Png, normalize},
};
use sqlx::PgPool;
use std::{io::Read, sync::Arc};

struct File {
    object: Object,
    width: i32,
    height: i32,
}

fn save(store: &Store, png: Png) -> std::io::Result<File> {
    Ok(File {
        object: store.write(
            Storage::Durable,
            png.bytes.as_slice(),
            png.bytes.len() as u64,
        )?,
        width: png.width as i32,
        height: png.height as i32,
    })
}

async fn process(store: Arc<Store>, source: String, size: i64) -> Result<[File; 2], Failure> {
    let reader = store.clone();
    let input = tokio::task::spawn_blocking(move || {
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
    .ok_or(Failure::Unavailable)?;
    let executable = std::env::current_exe().map_err(|_| Failure::Unavailable)?;
    let images = normalize(&executable, &input).await?;
    tokio::task::spawn_blocking(move || {
        let full = save(&store, images.full).ok()?;
        match save(&store, images.preview) {
            Ok(preview) => Some([full, preview]),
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

type Input = (i64, String, i64, Option<String>);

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
    let files = if let Some((_, key, size, _)) = &input {
        match process(store.clone(), key.clone(), *size).await {
            Ok(files) => Some(files),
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
                "SELECT fedis.publish_image($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
            )
            .bind(job.id)
            .bind(job.generation)
            .bind(input.as_ref().map(|i| i.0))
            .bind(input.as_ref().map(|i| &i.1));
            for index in 0..2 {
                let file = files.as_ref().map(|pair| &pair[index]);
                query = query
                    .bind(file.map(|f| f.object.key.as_str()))
                    .bind(file.map(|f| f.object.bytes as i64))
                    .bind(file.map(|f| f.width))
                    .bind(file.map(|f| f.height));
            }
            outcome = query.fetch_one(&mut **tx).await?;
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
            && let Some((_, source, _, thumb)) = input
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
