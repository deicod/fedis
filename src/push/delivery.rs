use super::*;
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use sqlx::PgPool;
use std::time::SystemTime;

pub(crate) struct Sender {
    pub(super) service: Service,
    pub(super) signing: SigningKey,
}

type Attempt = (Vec<u8>, Vec<u8>, i64, String, i32);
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

    pub(crate) async fn run(
        &self,
        pool: &PgPool,
        domain: &str,
        job: i64,
        generation: i64,
    ) -> Result<(), Error> {
        let Some((digest, ciphertext, alert, kind, _)) = attempt(pool, job, generation).await?
        else {
            return Ok(());
        };
        let device = self
            .service
            .open(&digest, &ciphertext)
            .map_err(|_| Error::Encoding)?;
        let url = Url::parse(&device.endpoint).map_err(|_| Error::InvalidRequest)?;
        let payload = json!({"notification_id":alert,"notification_type":kind,
            "preferred_locale":"en","title":"New notification","body":"Open Fedis to view it.",
            "icon":format!("https://{domain}/push/icon.svg")});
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
        match response {
            Ok(r) if r.status().is_success() => Ok(()),
            Err(Error::Denied) => Ok(()),
            Ok(_) => Err(Error::Http),
            Err(e) => Err(e),
        }
    }
}
