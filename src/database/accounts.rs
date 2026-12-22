use super::applications::random_value;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;

/// Return only to the local operator. Never log the handoff.
pub struct Provisioned {
    pub user_id: i64,
    pub handoff: String,
}

/// Provision a synthetic login on a dedicated operator connection.
/// PostgreSQL performs reservation, creation and audit in one statement.
pub async fn provision(
    operator: &mut PgConnection,
    email: &str,
    username: &str,
) -> Result<Provisioned, &'static str> {
    let handoff = random_value()?;
    let user_id = sqlx::query_scalar("SELECT fedis.provision_owner($1, $2, $3)")
        .bind(email)
        .bind(username)
        .bind(Sha256::digest(handoff.as_bytes()).as_slice())
        .fetch_one(operator)
        .await
        .map_err(|_| "owner provisioning failed")?;
    Ok(Provisioned { user_id, handoff })
}

/// Replace a pending handoff and invalidate any associated mailbox proof.
pub async fn reissue(
    operator: &mut PgConnection,
    user_id: i64,
) -> Result<Provisioned, &'static str> {
    let handoff = random_value()?;
    sqlx::query("SELECT fedis.reissue_handoff($1,$2)")
        .bind(user_id)
        .bind(Sha256::digest(handoff.as_bytes()).as_slice())
        .execute(operator)
        .await
        .map_err(|_| "handoff unavailable")?;
    Ok(Provisioned { user_id, handoff })
}

/// Disable a login across all profiles using a dedicated operator connection.
pub async fn disable(operator: &mut PgConnection, user_id: i64) -> Result<(), &'static str> {
    sqlx::query("SELECT fedis.disable_user($1)")
        .bind(user_id)
        .execute(operator)
        .await
        .map_err(|_| "login disablement failed")?;
    Ok(())
}
