use super::*;
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use sqlx::PgPool;
use std::time::SystemTime;

pub(crate) struct Sender {
    pub(super) service: Service,
    pub(super) signing: SigningKey,
}

/// Owner, sealed device, alert, its type, remaining seconds and the membership
/// if a browser of the web client receives it
type Attempt = (Vec<u8>, Vec<u8>, i64, String, i32, Option<i64>);
async fn attempt(pool: &PgPool, job: i64, generation: i64) -> Result<Option<Attempt>, Error> {
    sqlx::query_as("SELECT * FROM fedis.push_attempt($1,$2)")
        .bind(job)
        .bind(generation)
        .fetch_optional(pool)
        .await
        .map_err(|_| Error::Busy)
}

impl Sender {
    pub(crate) fn configured() -> Result<Option<Self>, &'static str> {
        let Ok(raw) = std::env::var("FEDIS_VAPID_PRIVATE_KEY") else {
            return Ok(None);
        };
        let invalid = "invalid push configuration";
        let keys = configured_keys().ok_or(invalid)?;
        let signing =
            SigningKey::from_slice(&decode(&raw).map_err(|_| invalid)?).map_err(|_| invalid)?;
        if signing.verifying_key().to_sec1_point(false).as_bytes()
            != decode(&keys.1).map_err(|_| invalid)?
        {
            return Err(invalid);
        }
        Ok(Some(Self {
            service: Service {
                keys: Some(keys),
                transport: Transport::new(Default::default()),
            },
            signing,
        }))
    }

    fn authorization(&self, url: &Url, domain: &str) -> Result<axum::http::HeaderValue, Error> {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|_| Error::Signing)?;
        let header = URL_SAFE_NO_PAD.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
        let claims = URL_SAFE_NO_PAD.encode(
            json!({"aud":url.origin().ascii_serialization(),
            "exp":now.as_secs()+3600,"sub":format!("https://{domain}/")})
            .to_string(),
        );
        let signed = format!("{header}.{claims}");
        let signature: Signature = self
            .signing
            .try_sign(signed.as_bytes())
            .map_err(|_| Error::Signing)?;
        let token = URL_SAFE_NO_PAD.encode(signature.to_bytes());
        let key =
            URL_SAFE_NO_PAD.encode(self.signing.verifying_key().to_sec1_point(false).as_bytes());
        format!("vapid t={signed}.{token}, k={key}")
            .parse()
            .map_err(|_| Error::Signing)
    }

    pub(crate) async fn deliver(
        &self,
        pool: &PgPool,
        domain: &str,
        job: i64,
        generation: i64,
    ) -> Result<(), sqlx::Error> {
        let (outcome, delay) = self
            .run(pool, domain, job, generation)
            .await
            .unwrap_or(("retry", 0));
        if outcome == "moved" {
            return Ok(());
        }
        let mut conn = pool.acquire().await?;
        database::check_session(&mut conn, domain)
            .await
            .map_err(|e| sqlx::Error::Protocol(e.into()))?;
        sqlx::query("SELECT fedis.finish_push($1,$2,$3,$4)")
            .bind(job)
            .bind(generation)
            .bind(outcome)
            .bind(delay)
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    pub(super) async fn run(
        &self,
        pool: &PgPool,
        domain: &str,
        job: i64,
        generation: i64,
    ) -> Result<(&'static str, i32), Error> {
        let Some((digest, ciphertext, alert, kind, _, member)) =
            attempt(pool, job, generation).await?
        else {
            return Ok(("skip", 0));
        };
        let device = self
            .service
            .open(&digest, &ciphertext)
            .map_err(|_| Error::Encoding)?;
        let url = Url::parse(&device.endpoint).map_err(|_| Error::InvalidRequest)?;
        if sqlx::query_scalar::<_, bool>("SELECT fedis.classify_push($1,$2,$3)")
            .bind(job)
            .bind(generation)
            .bind(provider(&url))
            .fetch_one(pool)
            .await
            .map_err(|_| Error::Busy)?
        {
            return Ok(("moved", 0));
        }
        let mut payload = json!({"notification_id":alert,"notification_type":kind,
            "preferred_locale":"en","title":"New notification","body":"Open Fedis to view it.",
            "icon":format!("https://{domain}/push/icon.svg")});
        // Somebody can act for several profiles in one browser.
        if let Some(member) = member {
            payload["membership"] = json!(member.to_string());
        }
        let body = ece::encrypt(
            &decode(&device.keys.p256dh).map_err(|_| Error::Encoding)?,
            &decode(&device.keys.auth).map_err(|_| Error::Encoding)?,
            payload.to_string().as_bytes(),
        )
        .map_err(|_| Error::Encoding)?;
        let auth = self.authorization(&url, domain)?;
        let response = self
            .service
            .transport
            .push(&url, auth, body.into(), async || {
                let live = attempt(pool, job, generation).await?.ok_or(Error::Denied)?;
                Ok(Some(live.4))
            })
            .await;
        Ok(classify(response))
    }
}

fn classify(response: Result<axum::http::Response<Bytes>, Error>) -> (&'static str, i32) {
    let response = match response {
        Ok(r) => r,
        Err(Error::Denied | Error::InvalidRequest | Error::Redirect) => return ("skip", 0),
        Err(_) => return ("retry", 0),
    };
    match response.status().as_u16() {
        200..=299 => ("sent", 0),
        404 | 410 => ("gone", 0),
        429 => ("limited", crate::outbound::retry_after(response.headers())),
        408 | 425 | 500..=599 => ("retry", crate::outbound::retry_after(response.headers())),
        _ => ("skip", 0),
    }
}

#[test]
fn provider_responses() {
    for (status, expected) in [
        (201, ("sent", 0)),
        (401, ("skip", 0)),
        (403, ("skip", 0)),
        (404, ("gone", 0)),
        (410, ("gone", 0)),
        (429, ("limited", 90)),
        (503, ("retry", 90)),
    ] {
        let reply = axum::http::Response::builder()
            .status(status)
            .header(header::RETRY_AFTER, 90)
            .body(Bytes::new())
            .unwrap();
        assert_eq!(classify(Ok(reply)), expected);
    }
    assert_eq!(classify(Err(Error::Timeout)), ("retry", 0));
}
