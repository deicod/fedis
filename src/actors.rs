//! Internal ActivityPub documents. HTTP callers must first enforce signed fetch policy.
use crate::outbound::SignatureFormat;
use actpub_httpsig::{CavageSigner, Component, Rfc9421Signer, RsaSigningKey, SigningKey};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305,
    aead::{Aead, Payload},
};
use openssl::{pkey::PKey, rsa::Rsa};
use serde_json::{Value, json};
use sqlx::PgConnection;
use std::sync::Arc;
use tokio::sync::Semaphore;
use zeroize::Zeroizing;

const FAILED: &str = "local actor unavailable";
static CPU: Semaphore = Semaphore::const_new(2);

type Record = (String, String, bool, Option<Vec<u8>>);

async fn lookup(
    db: &mut PgConnection,
    uri: &str,
    candidate: Option<Vec<u8>>,
    update: Option<(i64, i64, i64)>,
) -> Result<Option<Record>, &'static str> {
    let query = if let Some((job, token, item)) = update {
        sqlx::query_as("SELECT * FROM fedis.update_signer($1,$2,$3,$4,$5)")
            .bind(uri)
            .bind(candidate)
            .bind(job)
            .bind(token)
            .bind(item)
    } else {
        sqlx::query_as("SELECT * FROM fedis.local_actor($1, $2)")
            .bind(uri)
            .bind(candidate)
    };
    query.fetch_optional(db).await.map_err(|_| FAILED)
}

// Keep RSA work off the executor. Cancellation must not release a running job's slot.
pub(crate) async fn blocking<T: Send + 'static>(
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

struct Local {
    domain: String,
    handle: String,
    application: bool,
    der: Zeroizing<Vec<u8>>,
}

async fn load(
    db: &mut PgConnection,
    uri: &str,
    wrapping_key: &[u8; 32],
    update: Option<(i64, i64, i64)>,
) -> Result<Option<Local>, &'static str> {
    let Some(mut record) = lookup(db, uri, None, update).await? else {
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
        let Some(winner) = lookup(db, uri, Some(sealed), update).await? else {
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
    Ok(Some(Local {
        domain,
        handle,
        application,
        der,
    }))
}

/// A local signing identity. Keep it scoped to the authorized work.
#[derive(Clone)]
pub struct Signer {
    key_id: String,
    key: Arc<SigningKey>,
}

impl Signer {
    /// Use the same dedicated wrapping secret as document().
    pub async fn load(
        db: &mut PgConnection,
        uri: &str,
        wrapping_key: &[u8; 32],
    ) -> Result<Option<Self>, &'static str> {
        Self::for_delivery(db, uri, wrapping_key, None).await
    }

    pub(crate) async fn for_delivery(
        db: &mut PgConnection,
        uri: &str,
        wrapping_key: &[u8; 32],
        update: Option<(i64, i64, i64)>,
    ) -> Result<Option<Self>, &'static str> {
        let Some(local) = load(db, uri, wrapping_key, update).await? else {
            return Ok(None);
        };
        let key = blocking(move || RsaSigningKey::from_pkcs8_der(&local.der).ok()).await?;
        Ok(Some(Self {
            key_id: format!("{uri}#main-key"),
            key: Arc::new(SigningKey::Rsa(key)),
        }))
    }

    pub(crate) fn public_key(&self, uri: &str) -> Value {
        json!({"id":self.key_id,"owner":uri,"publicKeyPem":self.key.verifying_key().to_pem().replace("\r\n","\n")})
    }

    pub(crate) async fn sign<B: Send + 'static>(
        &self,
        mut request: hyper::Request<B>,
        format: SignatureFormat,
    ) -> Result<hyper::Request<B>, &'static str> {
        let signer = self.clone();
        blocking(move || {
            let post = request.method() == hyper::Method::POST;
            match format {
                SignatureFormat::Cavage => {
                    let mut covered = vec!["host", "date"];
                    if post {
                        covered.extend(["content-type", "digest"]);
                    }
                    covered.push("(request-target)");
                    CavageSigner::new(&signer.key, &signer.key_id)
                        .with_headers(covered)
                        .sign(&mut request)
                        .ok()?;
                }
                SignatureFormat::Rfc9421 => {
                    // The library derives the HTTPS target URI from Host and
                    // the origin-form path and query carried by HTTP/1.
                    let mut components = vec![
                        Component::Method,
                        Component::TargetUri,
                        Component::Header("date".into()),
                    ];
                    if post {
                        components.extend([
                            Component::Header("content-type".into()),
                            Component::Header("content-digest".into()),
                        ]);
                    }
                    Rfc9421Signer::new(&signer.key, &signer.key_id)
                        .with_created(
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .ok()?
                                .as_secs()
                                .try_into()
                                .ok()?,
                        )
                        .with_components(components)
                        .sign(&mut request)
                        .ok()?;
                }
            }
            Some(request)
        })
        .await
    }

    #[cfg(test)]
    pub(crate) fn fixture() -> Self {
        Self {
            key_id: "https://local.test/actor#main-key".into(),
            key: Arc::new(SigningKey::generate_rsa(actpub_httpsig::RsaBits::Rsa2048).unwrap()),
        }
    }
}

/// Use a dedicated random 32-byte wrapping key shared across processes and restarts.
/// The caller supplies the full reserved actor URI, independent of the current handle.
pub async fn document(
    db: &mut PgConnection,
    uri: &str,
    wrapping_key: &[u8; 32],
) -> Result<Option<Value>, &'static str> {
    let Some(Local {
        domain,
        handle,
        application,
        der,
    }) = load(db, uri, wrapping_key, None).await?
    else {
        return Ok(None);
    };
    let public = blocking(move || {
        let key = PKey::private_key_from_pkcs8(&der).ok()?;
        String::from_utf8(key.public_key_to_pem().ok()?).ok()
    })
    .await?;
    let mut doc = json!({
        "@context":["https://www.w3.org/ns/activitystreams","https://w3id.org/security/v1"],
        "id":uri, "type":if application {"Application"} else {"Person"},
        "preferredUsername":handle, "manuallyApprovesFollowers":false,
        "inbox":format!("{uri}/inbox"), "outbox":format!("{uri}/outbox"),
        "followers":format!("{uri}/followers"), "following":format!("{uri}/following"),
        "endpoints":{"sharedInbox":format!("https://{domain}/inbox")},
        "publicKey":{"id":format!("{uri}#main-key"),"owner":uri,"publicKeyPem":public}
    });
    if !application {
        let Some(profile) =
            sqlx::query_scalar::<_, Option<String>>("SELECT fedis.actor_profile($1)")
                .bind(uri)
                .fetch_one(db)
                .await
                .map_err(|_| FAILED)?
        else {
            return Ok(None);
        };
        let fields: serde_json::Map<String, Value> =
            serde_json::from_str(&profile).map_err(|_| FAILED)?;
        doc.as_object_mut().ok_or(FAILED)?.extend(fields);
        doc["url"] = json!(format!("https://{domain}/@{handle}"));
    }
    Ok(Some(doc))
}
