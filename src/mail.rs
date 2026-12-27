//! Only the isolated harness receives plaintext after commit. Production
//! handlers queue authenticated ciphertext before committing their changes.
use crate::{LocalMail, database, jobs::Lease, session};
use axum::http::StatusCode;
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305,
    aead::{Aead, Payload},
};
use lettre::{
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    message::Mailbox,
    transport::smtp::{
        authentication::Credentials,
        client::{Certificate, Tls, TlsParameters},
    },
};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use std::{env, sync::Arc, time::Duration};
use zeroize::Zeroizing;

const BUSY: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
const INVALID: &str = "invalid SMTP or mail key configuration";
pub const NOTICE: &str = "Account recovered. A new passkey replaced your previous sign-in methods.";

#[derive(Clone, Default)]
pub enum Mail {
    #[default]
    Disabled,
    Test(LocalMail),
    Queue(Arc<XChaCha20Poly1305>),
}

impl From<LocalMail> for Mail {
    fn from(mail: LocalMail) -> Self {
        Self::Test(mail)
    }
}

fn binding(kind: &str, email: &str, digest: &[u8]) -> Vec<u8> {
    [
        b"fedis-mail-v1\0".as_slice(),
        kind.as_bytes(),
        b"\0",
        email.as_bytes(),
        b"\0",
        digest,
    ]
    .concat()
}

impl Mail {
    pub fn configured() -> Result<Self, &'static str> {
        Ok(match Sender::configured()? {
            Some(sender) => Self::Queue(sender.cipher),
            None => Self::Disabled,
        })
    }

    pub async fn stage(
        &self,
        db: &mut PgConnection,
        kind: &str,
        email: &str,
        proof: &str,
        browser: Option<&[u8]>,
    ) -> Result<(), StatusCode> {
        let cipher = match self {
            Self::Disabled => return Err(BUSY),
            Self::Test(_) => return Ok(()),
            Self::Queue(key) => key,
        };
        let mut nonce = [0; 24];
        getrandom::fill(&mut nonce).map_err(|_| BUSY)?;
        let digest = session::digest(proof);
        // The notice is fixed text. Authenticate the handle digest without
        // retaining an encrypted copy of the handle itself.
        let msg = if kind == "notice" {
            &[][..]
        } else {
            proof.as_bytes()
        };
        let encrypted = cipher
            .encrypt(
                (&nonce).into(),
                Payload {
                    msg,
                    aad: &binding(kind, email, &digest),
                },
            )
            .map_err(|_| BUSY)?;
        sqlx::query(if kind == "signup" {
            "SELECT fedis.queue_signup($1,$2,$3,$4,$5)"
        } else {
            "SELECT fedis.queue_mail($1,$2,$3,$4,$5)"
        })
        .bind(email)
        .bind(kind)
        .bind(digest)
        .bind(browser)
        .bind([nonce.as_slice(), &encrypted].concat())
        .execute(db)
        .await
        .map_err(|_| BUSY)?;
        Ok(())
    }

    pub async fn commit(
        &self,
        mut tx: Transaction<'_, Postgres>,
        kind: &str,
        email: String,
        proof: String,
        browser: Option<&[u8]>,
        deliver: bool,
    ) -> Result<(), StatusCode> {
        // Do not leak account eligibility when delivery is unconfigured.
        if matches!(self, Self::Disabled) {
            return Err(BUSY);
        }
        if deliver {
            self.stage(&mut tx, kind, &email, &proof, browser).await?;
        }
        tx.commit().await.map_err(|_| BUSY)?;
        if deliver && let Self::Test(mail) = self {
            if kind == "signup" {
                mail.deliver(format!("signup:{email}"), proof)
            } else if kind == "appeal" {
                mail.deliver_appeal(&email, proof)
            } else {
                mail.deliver(email, proof)
            }
        }
        Ok(())
    }
}

pub struct Sender {
    cipher: Arc<XChaCha20Poly1305>,
    from: Mailbox,
    smtp: AsyncSmtpTransport<Tokio1Executor>,
}

type Prepared = (String, String, Vec<u8>, Vec<u8>, i64);

enum Outcome {
    Accepted,
    Retry,
    Permanent,
}

impl Sender {
    pub fn configured() -> Result<Option<Self>, &'static str> {
        if !env::vars_os().any(|(name, _)| {
            name == "FEDIS_MAIL_KEY" || name.to_string_lossy().starts_with("FEDIS_SMTP_")
        }) {
            return Ok(None);
        }
        let required = |name| {
            env::var(name)
                .ok()
                .filter(|v| !v.is_empty() && !v.contains(['\r', '\n']))
                .ok_or(INVALID)
        };
        let key = Zeroizing::new(
            crate::totp::parse_key(Some(required("FEDIS_MAIL_KEY")?)).ok_or(INVALID)?,
        );
        let host = required("FEDIS_SMTP_HOST")?;
        if !crate::config::canonical_host(&host) {
            return Err(INVALID);
        }
        let port = required("FEDIS_SMTP_PORT")?
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or(INVALID)?;
        let from = required("FEDIS_SMTP_FROM")?.parse().map_err(|_| INVALID)?;
        let auth = Credentials::new(
            required("FEDIS_SMTP_USER")?,
            required("FEDIS_SMTP_PASSWORD")?,
        );
        let mut tls = TlsParameters::builder(host.clone());
        if let Some(path) = env::var_os("FEDIS_SMTP_CA") {
            let pem = std::fs::read(path).map_err(|_| INVALID)?;
            tls = tls.add_root_certificate(Certificate::from_pem(&pem).map_err(|_| INVALID)?);
        }
        let tls = tls.build().map_err(|_| INVALID)?;
        let smtp = AsyncSmtpTransport::<Tokio1Executor>::relay(&host)
            .map_err(|_| INVALID)?
            .tls(Tls::Wrapper(tls))
            .port(port)
            .credentials(auth)
            .build();
        Ok(Some(Self {
            cipher: Arc::new(XChaCha20Poly1305::new((&*key).into())),
            from,
            smtp,
        }))
    }

    fn message(
        &self,
        domain: &str,
        email: &str,
        kind: &str,
        digest: &[u8],
        encrypted: &[u8],
    ) -> Option<Message> {
        let (nonce, ciphertext) = encrypted.split_at_checked(24)?;
        let clear = Zeroizing::new(
            self.cipher
                .decrypt(
                    nonce.into(),
                    Payload {
                        msg: ciphertext,
                        aad: &binding(kind, email, digest),
                    },
                )
                .ok()?,
        );
        let proof = std::str::from_utf8(&clear).ok()?;
        let (subject, body) = match kind {
            "signup" => (
                "Create your Fedis account",
                format!(
                    "Enter this code in the same signup window on {domain} within 15 minutes. If you did not request an account, ignore this message. Never share the code.\r\n\r\n{proof}"
                ),
            ),
            "enroll" => (
                "Confirm your mailbox",
                format!(
                    "Enter this code in the same window on {domain}. Never share the code.\r\n\r\n{proof}"
                ),
            ),
            "recover" => (
                "Account recovery",
                format!(
                    "Enter this code together with one of your recovery codes on {domain} within 15 minutes. If you did not ask for it, ignore this message. Never share the code.\r\n\r\n{proof}"
                ),
            ),
            "appeal" => {
                let address = if crate::web::offered() {
                    format!("https://{domain}/appeal")
                } else {
                    domain.to_owned()
                };
                (
                    "Decisions and appeals",
                    format!(
                        "Enter this code at {address} within 15 minutes. You can read the decisions about your profiles or your login and appeal. If you did not ask for it, ignore this message. Never share the code.\r\n\r\n{proof}"
                    ),
                )
            }
            "notice" => ("Passkey replaced", NOTICE.to_owned()),
            _ => return None,
        };
        Message::builder()
            .from(self.from.clone())
            .to(email.parse().ok()?)
            .subject(subject)
            .message_id(Some(format!("<{}@{domain}>", hex::encode(nonce))))
            .body(body)
            .ok()
    }

    pub async fn deliver(
        &self,
        pool: &PgPool,
        domain: &str,
        job: &Lease,
    ) -> Result<(), sqlx::Error> {
        let mut conn = pool.acquire().await?;
        database::check_session(&mut conn, domain)
            .await
            .map_err(|e| sqlx::Error::Protocol(e.into()))?;
        let start = tokio::time::Instant::now();
        let row: Option<Prepared> =
            sqlx::query_as("SELECT * FROM fedis.prepare_outgoing_mail($1,$2)")
                .bind(job.id)
                .bind(job.generation)
                .fetch_optional(&mut *conn)
                .await?;
        drop(conn);
        let Some((email, kind, digest, encrypted, ms)) = row else {
            return Ok(());
        };
        let deadline = start + Duration::from_millis(ms.clamp(0, 6000) as u64);
        let outcome =
            if let Some(message) = self.message(domain, &email, &kind, &digest, &encrypted) {
                if tokio::time::Instant::now() >= deadline {
                    Outcome::Retry
                } else {
                    match tokio::time::timeout_at(deadline, self.smtp.send(message)).await {
                        Ok(Ok(_)) => Outcome::Accepted,
                        Ok(Err(err)) if err.is_permanent() => Outcome::Permanent,
                        _ => Outcome::Retry,
                    }
                }
            } else {
                Outcome::Retry
            };
        let retry = match outcome {
            Outcome::Accepted => None,
            Outcome::Retry if job.generation < 8 => {
                eprintln!("mail delivery deferred");
                Some(5_u16 << (job.generation - 1))
            }
            _ => {
                eprintln!("mail delivery stopped");
                None
            }
        };
        job.finish(pool, domain, async |_| Ok(retry)).await?;
        Ok(())
    }
}

pub async fn cleanup(pool: &PgPool, domain: &str) -> Result<(), sqlx::Error> {
    let mut conn = pool.acquire().await?;
    database::check_session(&mut conn, domain)
        .await
        .map_err(|e| sqlx::Error::Protocol(e.into()))?;
    sqlx::query("SELECT fedis.clean_signups()")
        .execute(&mut *conn)
        .await?;
    sqlx::query("SELECT fedis.clean_mail()")
        .execute(&mut *conn)
        .await?;
    Ok(())
}
