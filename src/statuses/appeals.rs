use super::reports::{links, run};
use super::*;
use crate::pagination::{Cursor, Request as Scan};
use crate::{database, session};
use axum::extract::{Path, RawQuery};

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
            // Only the owner of the mailbox has a proof, so the answer may tell
            // a wrong or expired one from an empty inbox.
            sqlx::query_scalar::<_, Option<String>>("SELECT fedis.appeal_inbox($1,$2)")
                .bind(session::digest(&proof))
                .bind(before)
                .fetch_one(&mut *db)
                .await
                .map_err(|_| busy())?
                .map(response)
                .ok_or_else(|| error(StatusCode::NOT_FOUND))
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

/// Whether a page shows answered appeals, with the filter as sent for its links
fn filter(query: &str) -> Option<(bool, Vec<(String, String)>)> {
    let given: Vec<_> = url::form_urlencoded::parse(query.as_bytes())
        .filter(|(key, _)| key == "status")
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    let closed = match &given[..] {
        [] => false,
        [(_, value)] => match value.as_str() {
            "pending" => false,
            "closed" => true,
            _ => return None,
        },
        _ => return None,
    };
    Some((closed, given))
}

/// Appeals about the accounts that somebody may review. Fedis records every page,
/// because it has the messages.
pub(crate) async fn list(
    State(instance): State<Instance>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let query = query.unwrap_or_default();
    let refused = || error(StatusCode::BAD_REQUEST);
    let scan = Scan::staff(&query).ok_or_else(refused)?.single();
    let (closed, given) = filter(&query).ok_or_else(refused)?;
    let profile =
        verification::profile(&instance, headers, &["admin:read", "admin:read:appeals"]).await?;
    let found = sqlx::query_as("SELECT * FROM fedis.list_appeals($1,$2,$3,$4,$5,$6)")
        .bind(profile.digest.to_vec())
        .bind(closed)
        .bind(scan.above.map_or(0, Cursor::get))
        .bind(scan.below.map(Cursor::get))
        .bind(scan.ascending)
        .bind(scan.limit as i32);
    let Value::Array(page) = run(&instance, found).await? else {
        return Err(busy());
    };
    let link = links(
        &format!("https://{}/api/v1/admin/appeals", instance.domain),
        &given,
        scan.limit,
        page.len() == scan.limit,
        &page,
    );
    let mut response = ([(header::CACHE_CONTROL, "no-store")], Json(page)).into_response();
    if let Some(link) = link.and_then(|link| link.parse().ok()) {
        response.headers_mut().insert(header::LINK, link);
    }
    Ok(response)
}
