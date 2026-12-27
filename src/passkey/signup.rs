//! Public signup has no operator handoff. Keep the WebAuthn user handle
//! tied to a confirmed, anonymous session until the final transaction.
use super::*;
use sqlx::{Postgres, Transaction};

const MAIL_RESPONSE_FLOOR: Duration = Duration::from_millis(150);

impl Service {
    pub(crate) fn has_mail(&self) -> bool {
        !matches!(self.mail, crate::mail::Mail::Disabled)
    }
}

/// Keep the existing ASCII local part and use the same domain format as the staff list.
fn mailbox(address: &str) -> Option<String> {
    if address.len() > 1024 {
        return None;
    }
    let (name, host) = address.split_once('@')?;
    if !name.is_ascii()
        || !host
            .bytes()
            .all(|c| !c.is_ascii() || c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
    {
        return None;
    }
    let host = crate::domain_policy::normalize(host).ok()?;
    let mailbox = format!("{}@{host}", name.to_ascii_lowercase());
    (mailbox.len() <= 254).then_some(mailbox)
}

pub(super) async fn request(
    service: &Service,
    mut tx: Transaction<'_, Postgres>,
    digest: &[u8],
    email: &str,
) -> Result<Response, StatusCode> {
    if !service.has_mail() {
        return Err(DENIED);
    }
    let email = mailbox(email).ok_or(DENIED)?;
    let now = Instant::now();
    if !service.signups.admit(now) {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    let result = async {
        let proof = random_value().map_err(|_| UNAVAILABLE)?;
        let deliver = sqlx::query_scalar("SELECT fedis.request_signup($1,$2,$3)")
            .bind(digest)
            .bind(&email)
            .bind(session::digest(&proof))
            .fetch_one(&mut *tx)
            .await
            .map_err(|_| DENIED)?;
        service
            .mail
            .commit(tx, "signup", email, proof, Some(digest), deliver)
            .await
    }
    .await;
    // Let queuing and refusing mail share a response floor without holding a connection.
    tokio::time::sleep_until((now + MAIL_RESPONSE_FLOOR).into()).await;
    result?;
    Ok(DONE.into_response())
}

pub(super) async fn start(
    service: &Service,
    db: &mut PgConnection,
    digest: &[u8],
    email: &str,
    username: String,
    confirmation: String,
) -> Result<(Value, Option<i64>, String), StatusCode> {
    if !service.has_mail() || username.len() > 30 || confirmation.len() != 64 {
        return Err(DENIED);
    }
    let email = mailbox(email).ok_or(DENIED)?;
    service.signup_starts.admit(&email)?;
    let handle: String =
        sqlx::query_scalar::<_, Option<String>>("SELECT fedis.signup_target($1,$2,$3,$4)")
            .bind(digest)
            .bind(&email)
            .bind(session::digest(&confirmation))
            .bind(username)
            .fetch_one(db)
            .await
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
    let (options, state) =
        registration_options(service, handle.parse().map_err(|_| DENIED)?, &email, vec![])?;
    Ok((
        options,
        None,
        format!("signup:{}", serialized(&(handle, state))?),
    ))
}

pub(super) async fn finish(
    service: &Service,
    db: &mut PgConnection,
    digest: &[u8],
    state: &str,
    credential: Value,
) -> Result<Response, StatusCode> {
    if !service.has_mail() {
        return Err(DENIED);
    }
    let (handle, state): (String, PasskeyRegistration) =
        serde_json::from_str(state).map_err(|_| DENIED)?;
    let key = verified_registration(service, &state, credential)?;
    let created: bool = sqlx::query_scalar("SELECT fedis.activate_signup($1,$2,$3,$4)")
        .bind(digest)
        .bind(handle)
        .bind(key.cred_id())
        .bind(serialized(&key)?)
        .fetch_one(db)
        .await
        .map_err(|_| DENIED)?;
    if !created {
        return Err(DENIED);
    }
    // Keep pending OAuth interactions. Authentication still requires a
    // separate discoverable assertion, session rotation and explicit consent.
    Ok(DONE.into_response())
}
