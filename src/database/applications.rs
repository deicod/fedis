use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use std::fmt;
use subtle::ConstantTimeEq;

/// Creation response. Only the digest of the random secret reaches PostgreSQL.
pub struct Registration {
    pub id: i64,
    pub client_id: String,
    secret: String,
}

impl Registration {
    pub fn client_secret(&self) -> &str {
        &self.secret
    }
}

impl fmt::Debug for Registration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Registration")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

pub(crate) fn random_value() -> Result<String, &'static str> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| "credential generation failed")?;
    Ok(hex::encode(bytes))
}

/// Insert validated metadata in one statement, optionally inside a caller's transaction.
pub async fn create(
    connection: &mut PgConnection,
    name: &str,
    website: Option<&str>,
    callbacks: &[String],
    scopes: &[String],
) -> Result<Registration, &'static str> {
    let client_id = random_value()?;
    let secret = random_value()?;
    let id = sqlx::query_scalar(
        "INSERT INTO fedis.oauth_applications
             (client_id, secret_digest, name, website, callbacks, scopes)
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
    )
    .bind(&client_id)
    .bind(Sha256::digest(secret.as_bytes()).as_slice())
    .bind(name)
    .bind(website)
    .bind(callbacks)
    .bind(scopes)
    .fetch_one(connection)
    .await
    .map_err(|_| "application creation failed")?;
    Ok(Registration {
        id,
        client_id,
        secret,
    })
}

/// A matching secret alone says nothing about enrollment or user authority.
pub async fn verify_secret(
    connection: &mut PgConnection,
    client_id: &str,
    candidate: &str,
) -> Result<bool, &'static str> {
    let stored: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT secret_digest FROM fedis.oauth_applications WHERE client_id = $1",
    )
    .bind(client_id)
    .fetch_optional(connection)
    .await
    .map_err(|_| "application lookup failed")?;
    Ok(stored.is_some_and(|digest| {
        digest
            .ct_eq(Sha256::digest(candidate.as_bytes()).as_slice())
            .into()
    }))
}
