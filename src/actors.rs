//! Internal ActivityPub documents. HTTP callers must first enforce signed fetch policy.
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305,
    aead::{Aead, Payload},
};
use openssl::{pkey::PKey, rsa::Rsa};
use serde_json::{Value, json};
use sqlx::PgConnection;
use tokio::sync::Semaphore;
use zeroize::Zeroizing;

const FAILED: &str = "local actor unavailable";
static CPU: Semaphore = Semaphore::const_new(2);

type Record = (String, String, bool, Option<Vec<u8>>);

async fn lookup(
    db: &mut PgConnection,
    uri: &str,
    candidate: Option<Vec<u8>>,
) -> Result<Option<Record>, &'static str> {
    sqlx::query_as("SELECT * FROM fedis.local_actor($1, $2)")
        .bind(uri)
        .bind(candidate)
        .fetch_optional(db)
        .await
        .map_err(|_| FAILED)
}

// Keep RSA work off the executor. Cancellation must not release a running job's slot.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Option<T> + Send + 'static,
) -> Result<T, &'static str> {
    let permit = CPU.try_acquire().map_err(|_| FAILED)?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    })
    .await
    .ok()
    .flatten()
    .ok_or(FAILED)
}

/// Use a dedicated random 32-byte wrapping key shared across processes and restarts.
/// The caller supplies the full reserved actor URI, independent of the current handle.
pub async fn document(
    db: &mut PgConnection,
    uri: &str,
    wrapping_key: &[u8; 32],
) -> Result<Option<Value>, &'static str> {
    let Some(mut record) = lookup(db, uri, None).await? else {
        return Ok(None);
    };
    let cipher = XChaCha20Poly1305::new(wrapping_key.into());
    if record.3.is_none() {
        let der = blocking(|| {
            let key = PKey::from_rsa(Rsa::generate(3072).ok()?).ok()?;
            Some(Zeroizing::new(key.private_key_to_pkcs8().ok()?))
        })
        .await?;
        let mut sealed = vec![0; 24];
        getrandom::fill(&mut sealed).map_err(|_| FAILED)?;
        let ciphertext = cipher
            .encrypt(
                sealed.as_slice().into(),
                Payload {
                    msg: &der,
                    aad: uri.as_bytes(),
                },
            )
            .map_err(|_| FAILED)?;
        sealed.extend(ciphertext);
        // Concurrent first reads must all publish the winning key.
        let Some(winner) = lookup(db, uri, Some(sealed)).await? else {
            return Ok(None);
        };
        record = winner;
    }
    let (domain, handle, application, sealed) = record;
    let sealed = sealed.ok_or(FAILED)?;
    let (nonce, msg) = sealed.split_at_checked(24).ok_or(FAILED)?;
    let der = Zeroizing::new(
        cipher
            .decrypt(
                nonce.into(),
                Payload {
                    msg,
                    aad: uri.as_bytes(),
                },
            )
            .map_err(|_| FAILED)?,
    );
    let public = blocking(move || {
        let key = PKey::private_key_from_pkcs8(&der).ok()?;
        String::from_utf8(key.public_key_to_pem().ok()?).ok()
    })
    .await?;
    Ok(Some(json!({
        "@context":["https://www.w3.org/ns/activitystreams","https://w3id.org/security/v1"],
        "id":uri, "type":if application {"Application"} else {"Person"},
        "preferredUsername":handle,
        "inbox":format!("{uri}/inbox"), "outbox":format!("{uri}/outbox"),
        "followers":format!("{uri}/followers"), "following":format!("{uri}/following"),
        "endpoints":{"sharedInbox":format!("https://{domain}/inbox")},
        "publicKey":{"id":format!("{uri}#main-key"),"owner":uri,"publicKeyPem":public}
    })))
}
