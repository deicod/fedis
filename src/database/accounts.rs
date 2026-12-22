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
