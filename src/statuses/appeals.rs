use super::*;
use crate::{database, session};
use axum::extract::Path;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Link {
        email: String,
    },
    Inbox {
        proof: String,
        before: Option<String>,
    },
    Submit {
        proof: String,
        id: String,
        message: String,
    },
}

fn busy() -> Response {
    error(StatusCode::SERVICE_UNAVAILABLE)
}
fn invalid() -> Response {
    error(StatusCode::UNPROCESSABLE_ENTITY)
}
fn response(body: String) -> Response {
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_TYPE, "application/json"),
        ],
        body,
    )
        .into_response()
}

pub(crate) async fn handle(
    State(instance): State<Instance>,
    Json(request): Json<Request>,
) -> Result<Response, Response> {
    let service = &instance.recovery;
    let mut db = instance.pool.acquire().await.map_err(|_| busy())?;
    database::check_session(&mut db, &instance.domain)
        .await
        .map_err(|_| busy())?;
    match request {
        Request::Link { email } => {
            if email.is_empty() || email.len() > 254 || !email.is_ascii() || email.contains('\0') {
                return Err(invalid());
            }
            let email = email.to_ascii_lowercase();
            service.appeals.admit(&email).map_err(error)?;
            let proof = database::applications::random_value().map_err(|_| busy())?;
            let mut tx = sqlx::Connection::begin(&mut *db)
                .await
                .map_err(|_| busy())?;
            let deliver: bool = sqlx::query_scalar("SELECT fedis.appeal_link($1,$2)")
                .bind(&email)
                .bind(session::digest(&proof))
                .fetch_one(&mut *tx)
                .await
                .map_err(|_| busy())?;
            service
                .mail
                .commit(tx, "appeal", email, proof, None, deliver)
                .await
                .map_err(error)?;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        Request::Inbox { proof, before } => {
            let before = before
                .as_deref()
                .map(|s| status_id(s).ok_or_else(invalid))
                .transpose()?;
            sqlx::query_scalar("SELECT fedis.appeal_inbox($1,$2)")
                .bind(session::digest(&proof))
                .bind(before)
                .fetch_one(&mut *db)
                .await
                .map(response)
                .map_err(|_| busy())
        }
        Request::Submit { proof, id, message } => {
            if message.trim().is_empty() || message.contains('\0') || message.chars().count() > 2000
            {
                return Err(invalid());
            }
            let accepted: bool = sqlx::query_scalar("SELECT fedis.submit_appeal($1,$2,$3)")
                .bind(session::digest(&proof))
                .bind(status_id(&id).ok_or_else(invalid)?)
                .bind(message)
                .fetch_one(&mut *db)
                .await
                .map_err(|_| busy())?;
            if !accepted {
                return Err(error(StatusCode::NOT_FOUND));
            }
            Ok(StatusCode::NO_CONTENT.into_response())
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Review {
    action: String,
}

pub(crate) async fn review(
    State(instance): State<Instance>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<Review>,
) -> Result<Response, Response> {
    let profile =
        verification::profile(&instance, headers, &["admin:write", "admin:write:appeals"]).await?;
    if !matches!(input.action.as_str(), "read_appeal" | "approve" | "reject") {
        return Err(invalid());
    }
    let mut db = instance.pool.acquire().await.map_err(|_| busy())?;
    database::check_session(&mut db, &instance.domain)
        .await
        .map_err(|_| busy())?;
    sqlx::query_scalar::<_, Option<String>>("SELECT fedis.review_appeal($1,$2,$3)")
        .bind(profile.digest.as_slice())
        .bind(status_id(&id).ok_or_else(invalid)?)
        .bind(input.action)
        .fetch_one(&mut *db)
        .await
        .map_err(|_| busy())?
        .map(response)
        .ok_or_else(|| error(StatusCode::NOT_FOUND))
}
