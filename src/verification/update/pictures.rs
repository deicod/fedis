use super::*;
use crate::{
    media::{Storage, images},
    uploads,
};
use tokio::{task::spawn_blocking, time::timeout};

fn failure(status: StatusCode) -> Response {
    let message = match status {
        StatusCode::UNAUTHORIZED => "invalid_token",
        StatusCode::FORBIDDEN => "This action is not allowed",
        StatusCode::UNPROCESSABLE_ENTITY => "Invalid profile image",
        StatusCode::INSUFFICIENT_STORAGE => "Media quota exceeded",
        _ => "server_error",
    };
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"error":message})),
    )
        .into_response()
}

fn database_failure(e: sqlx::Error) -> Response {
    match e.as_database_error().and_then(|e| e.code()).as_deref() {
        Some("42501") => failure(StatusCode::FORBIDDEN),
        Some("53100") => failure(StatusCode::INSUFFICIENT_STORAGE),
        _ => unavailable(),
    }
}

pub(super) async fn save(
    instance: &Instance,
    service: &crate::uploads::Service,
    digest: &[u8],
    changes: Changes<'_>,
) -> Result<Response, Response> {
    let store = service.store.as_ref().ok_or_else(unavailable)?;
    let ticket = timeout(Duration::from_secs(3), async {
        sqlx::query_scalar::<_, Option<String>>("SELECT fedis.reserve_profile_images($1)")
            .bind(digest)
            .fetch_one(&mut *uploads::connection(instance).await.map_err(failure)?)
            .await
            .map_err(database_failure)?
            .ok_or_else(|| failure(StatusCode::INSUFFICIENT_STORAGE))
    })
    .await
    .map_err(|_| unavailable())??;

    let mut keys = Vec::new();
    let attempt = async {
        let executable = std::env::current_exe().map_err(|_| unavailable())?;
        let mut files = Vec::new();
        for (slot, input) in ["avatar", "header"].into_iter().zip(changes.images) {
            let Some(input) = input else { continue };
            let image = images::normalize(&executable, input)
                .await
                .map_err(|e| match e {
                    images::Failure::Invalid => failure(StatusCode::UNPROCESSABLE_ENTITY),
                    images::Failure::Unavailable => unavailable(),
                })?
                .full;
            let writer = store.clone();
            let object = spawn_blocking(move || {
                writer.write(
                    Storage::Durable,
                    image.bytes.as_slice(),
                    image.bytes.len() as u64,
                )
            })
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?;
            files.push(json!({
                "slot": slot, "object_key": object.key.as_str(), "bytes": object.bytes,
                "width": image.width, "height": image.height, "type": image.mime
            }));
            keys.push(object.key);
        }
        let publish = async {
            sqlx::query_scalar::<_, Option<String>>(
                "SELECT fedis.update_profile_images($1,$2,$3,$4,$5,$6,$7,$8,$9::text::jsonb)",
            )
            .bind(digest)
            .bind(changes.name)
            .bind(changes.note)
            .bind(changes.fields.as_ref().map(|(names, _)| names.as_slice()))
            .bind(changes.fields.as_ref().map(|(_, values)| values.as_slice()))
            .bind(changes.discoverable)
            .bind(changes.indexable)
            .bind(&ticket)
            .bind(json!(files).to_string())
            .fetch_one(&mut *uploads::connection(instance).await.map_err(failure)?)
            .await
            .map_err(database_failure)
        };
        let details = timeout(Duration::from_secs(3), publish)
            .await
            .map_err(|_| unavailable())??
            .ok_or_else(|| failure(StatusCode::UNAUTHORIZED))?;
        Ok((
            [(header::CACHE_CONTROL, "no-store")],
            Json(credential_details(Some(&details))?),
        )
            .into_response())
    };
    let attempt = attempt.await;
    // Cancellation and publication consume the same ticket. If a commit
    // acknowledgement was lost, leave reconciliation to the worker.
    if attempt.is_err() {
        let cancelled = timeout(Duration::from_secs(3), async {
            sqlx::query_scalar::<_, bool>("SELECT fedis.cancel_media($1)")
                .bind(ticket)
                .fetch_one(&mut *uploads::connection(instance).await.ok()?)
                .await
                .ok()
        })
        .await;
        if matches!(cancelled, Ok(Some(true))) {
            let store = store.clone();
            let _ = spawn_blocking(move || {
                for key in keys {
                    let _ = store.delete(&key);
                }
            })
            .await;
        }
    }
    attempt
}
