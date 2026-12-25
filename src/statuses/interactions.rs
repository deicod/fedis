use super::*;
use crate::pagination::{Cursor, Request};
use axum::{
    extract::{Path, RawQuery},
    routing::{MethodRouter, get, post},
};

pub(crate) fn change(kind: &'static str, adding: bool) -> MethodRouter<Instance> {
    post(
        move |State(instance): State<Instance>,
              Path(raw): Path<String>,
              RawQuery(query): RawQuery,
              headers: HeaderMap,
              body: Bytes| async move {
            // Never silently widen a requested audience.
            if kind == "reblog" && (!body.is_empty() || query.is_some_and(|q| !q.is_empty())) {
                return Err(error(StatusCode::UNPROCESSABLE_ENTITY));
            }
            let granted: &[&str] = match kind {
                "mute" => &["write", "write:mutes"],
                _ => &["write"],
            };
            let profile = verification::profile(&instance, headers, granted).await?;
            let forbidden = || error(StatusCode::FORBIDDEN);
            if !profile
                .scopes
                .iter()
                .any(|s| matches!(s.as_str(), "read" | "read:statuses"))
            {
                return Err(forbidden());
            }
            if adding && kind == "reblog" {
                crate::abuse::Attempt::new("post")
                    .local(&instance, &profile.digest)
                    .await?;
            }
            let missing = || error(StatusCode::NOT_FOUND);
            let id = status_id(&raw).ok_or_else(missing)?;
            let unavailable = || error(StatusCode::SERVICE_UNAVAILABLE);
            let failed = |cause: sqlx::Error| {
                crate::database::report(kind, Some(&cause));
                unavailable()
            };
            let update = async {
                let mut tx = instance.pool.begin().await.map_err(failed)?;
                crate::database::check_session(&mut tx, &instance.domain)
                    .await
                    .map_err(|_| unavailable())?;
                let digest = profile.digest.as_slice();
                let id = if kind == "reblog" {
                    match sqlx::query_scalar::<_, Option<i64>>(
                        "SELECT fedis.change_boost($1,$2,$3)",
                    )
                    .bind(digest)
                    .bind(id)
                    .bind(adding)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(failed)?
                    {
                        None => return Err(forbidden()),
                        Some(0) => return Err(missing()),
                        Some(result) => result,
                    }
                } else {
                    let command = if kind == "mute" {
                        sqlx::query_scalar::<_, Option<bool>>("SELECT fedis.mute_thread($1,$2,$3)")
                            .bind(digest)
                            .bind(id)
                    } else {
                        sqlx::query_scalar("SELECT fedis.change_interaction($1,$2,$3,$4)")
                            .bind(digest)
                            .bind(id)
                            .bind(kind)
                    };
                    match command
                        .bind(adding)
                        .fetch_one(&mut *tx)
                        .await
                        .map_err(failed)?
                    {
                        None => return Err(forbidden()),
                        Some(false) => return Err(missing()),
                        Some(true) => id,
                    }
                };
                // As in posts::publish, the answer includes a new boost.
                sqlx::query("SET CONSTRAINTS fedis.count_status IMMEDIATE")
                    .execute(&mut *tx)
                    .await
                    .map_err(failed)?;
                let row = sqlx::query("SELECT * FROM fedis.status_lookup($1,$2)")
                    .bind(id)
                    .bind(digest)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(failed)?
                    .ok_or_else(missing)?;
                let status = render(&row, true, false)
                    .map_err(|_| unavailable())?
                    .ok_or_else(missing)?;
                tx.commit().await.map_err(failed)?;
                Ok(([(header::CACHE_CONTROL, "no-store")], Json(status)).into_response())
            };
            tokio::time::timeout(Duration::from_secs(3), update)
                .await
                .map_err(|_| {
                    crate::database::report(kind, None);
                    unavailable()
                })?
        },
    )
}

pub(crate) fn saved(kind: &'static str) -> MethodRouter<Instance> {
    get(
        move |State(instance): State<Instance>, RawQuery(query): RawQuery, headers: HeaderMap| {
            saved_page(instance, query, headers, kind)
        },
    )
}

async fn saved_page(
    instance: Instance,
    query: Option<String>,
    headers: HeaderMap,
    kind: &'static str,
) -> Result<Response, Response> {
    let profile = verification::profile(&instance, headers, &["read"]).await?;
    let request = Request::parse(query.as_deref().unwrap_or_default())
        .ok_or_else(|| error(StatusCode::BAD_REQUEST))?;
    let unavailable = || error(StatusCode::SERVICE_UNAVAILABLE);
    let endpoint = url::Url::parse(&format!("https://{}/api/v1/{kind}s", instance.domain))
        .map_err(|_| unavailable())?;
    let kind = kind.to_owned();
    let load = async {
        let mut conn = instance.pool.acquire().await.map_err(|_| ())?;
        crate::database::check_session(&mut conn, &instance.domain)
            .await
            .map_err(|_| ())?;
        request
            .page(async move |scan| {
                let rows = sqlx::query("SELECT * FROM fedis.saved_page($1,$2,$3,$4,$5,$6)")
                    .bind(profile.digest.as_slice())
                    .bind(scan.above.map_or(0, Cursor::get))
                    .bind(scan.below.map(Cursor::get))
                    .bind(scan.ascending)
                    .bind(scan.limit as i32)
                    .bind(&kind)
                    .fetch_all(&mut *conn)
                    .await?;
                Ok::<_, sqlx::Error>(render_batch(&rows, true)?.into_iter().collect())
            })
            .await
            .map_err(|_| ())
    };
    let page = tokio::time::timeout(Duration::from_secs(3), load)
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
    page_response(page, endpoint, false)
}
