use crate::{Instance, password::admit, session};
use axum::{
    Json,
    body::Bytes,
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305,
    aead::{Aead, Payload},
};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use qrcodegen::{QrCode, QrCodeEcc};
use serde::Deserialize;
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::Instant,
};
use totp_rs::{Algorithm, TOTP};

const DENIED: StatusCode = StatusCode::FORBIDDEN;
const BUSY: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

#[derive(Default)]
struct Limits {
    sources: HashMap<IpAddr, (Instant, u8)>,
    users: HashMap<i64, (Instant, u8)>,
}

#[derive(Clone)]
pub(super) struct Service {
    cipher: Option<Arc<XChaCha20Poly1305>>,
    limits: Arc<Mutex<Limits>>,
}

pub(super) fn parse_key(value: Option<String>) -> Option<[u8; 32]> {
    let mut key = [0; 32];
    hex::decode_to_slice(value?, &mut key).ok()?;
    Some(key)
}

impl Service {
    pub(super) fn new(key: Option<[u8; 32]>) -> Self {
        Self {
            cipher: key.map(|k| Arc::new(XChaCha20Poly1305::new(&k.into()))),
            limits: Default::default(),
        }
    }
    fn cipher(&self) -> Result<&XChaCha20Poly1305, StatusCode> {
        self.cipher.as_deref().ok_or(BUSY)
    }
    fn seal(&self, user: i64, seed: &[u8]) -> Result<Vec<u8>, StatusCode> {
        let mut nonce = [0; 24];
        getrandom::fill(&mut nonce).map_err(|_| BUSY)?;
        let ciphertext = self
            .cipher()?
            .encrypt(
                (&nonce).into(),
                Payload {
                    msg: seed,
                    aad: &user.to_be_bytes(),
                },
            )
            .map_err(|_| BUSY)?;
        Ok([nonce.as_slice(), &ciphertext].concat())
    }
    fn open(&self, user: i64, sealed: &[u8]) -> Result<Vec<u8>, StatusCode> {
        let (nonce, msg) = sealed.split_at_checked(24).ok_or(BUSY)?;
        self.cipher()?
            .decrypt(
                nonce.into(),
                Payload {
                    msg,
                    aad: &user.to_be_bytes(),
                },
            )
            .map_err(|_| BUSY)
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Enroll {},
    Confirm { code: String },
    Complete { code: String },
}

fn authenticator(seed: Vec<u8>) -> Result<TOTP, StatusCode> {
    TOTP::new(Algorithm::SHA1, 6, 0, 30, seed).map_err(|_| BUSY)
}

/// The rows of a QR code, `1` for a dark module. Apps read the
/// [address](https://github.com/google/google-authenticator/wiki/Key-Uri-Format)
/// in it. Everything it leaves out has the default of the format.
fn modules(domain: &str, email: &str, secret: &str) -> Result<Vec<String>, StatusCode> {
    let label = utf8_percent_encode(email, NON_ALPHANUMERIC);
    let address = format!("otpauth://totp/{domain}:{label}?secret={secret}&issuer={domain}");
    let code = QrCode::encode_text(&address, QrCodeEcc::Medium).map_err(|_| BUSY)?;
    let shade = |x, y| if code.get_module(x, y) { '1' } else { '0' };
    let side = 0..code.size();
    let row = |y| side.clone().map(|x| shade(x, y)).collect();
    Ok(side.clone().map(row).collect())
}

pub(super) async fn handle(
    State(instance): State<Instance>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    let (id, request) = session::json_post::<Request>(&headers, &instance.domain, &body)?;
    let service = &instance.totp;
    service.cipher()?;
    admit(
        &mut service.limits.lock().unwrap().sources,
        peer.ip().to_canonical(),
        30,
        Instant::now(),
    )?;
    let enrolling = !matches!(request, Request::Complete { .. });
    let digest = session::digest(&id);
    let mut tx = instance.pool.begin().await.map_err(|_| BUSY)?;
    let (user, sealed, tick): (i64, Option<Vec<u8>>, i64) =
        sqlx::query_as("SELECT * FROM fedis.totp_context($1,$2)")
            .bind(&digest)
            .bind(enrolling)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| BUSY)?
            .ok_or(DENIED)?;
    admit(
        &mut service.limits.lock().unwrap().users,
        user,
        8,
        Instant::now(),
    )?;
    let code = match request {
        Request::Enroll {} => {
            let mut seed = vec![0; 20];
            getrandom::fill(&mut seed).map_err(|_| BUSY)?;
            let started: bool = sqlx::query_scalar("SELECT fedis.start_totp($1,$2,$3)")
                .bind(&digest)
                .bind(user)
                .bind(service.seal(user, &seed)?)
                .fetch_one(&mut *tx)
                .await
                .map_err(|_| BUSY)?;
            if !started {
                return Err(DENIED);
            }
            let secret = authenticator(seed)?.get_secret_base32();
            let email: String =
                sqlx::query_scalar("SELECT login FROM fedis.security_context($1,true)")
                    .bind(&digest)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(|_| BUSY)?;
            let qr = modules(&instance.domain, &email, &secret)?;
            tx.commit().await.map_err(|_| BUSY)?;
            return Ok((
                [(header::CACHE_CONTROL, "no-store")],
                Json(serde_json::json!({"secret":secret,"qr":qr})),
            )
                .into_response());
        }
        Request::Confirm { code } | Request::Complete { code } => code,
    };
    let sealed = sealed.ok_or(DENIED)?;
    if !authenticator(service.open(user, &sealed)?)?.check(&code, tick as u64 * 30) {
        // Whoever enrolls is signed in and may know that only the code was wrong.
        return Err(if enrolling {
            StatusCode::UNPROCESSABLE_ENTITY
        } else {
            DENIED
        });
    }
    let consumed: bool = sqlx::query_scalar("SELECT fedis.consume_totp($1,$2,$3,$4,$5)")
        .bind(digest)
        .bind(enrolling)
        .bind(user)
        .bind(sealed)
        .bind(tick)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| BUSY)?;
    if !consumed {
        return Err(DENIED);
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    if !enrolling {
        let next =
            session::authenticate(&mut tx, &id, user, session::Authentication::PasswordAndTotp)
                .await?
                .ok_or(DENIED)?;
        response
            .headers_mut()
            .insert(header::SET_COOKIE, session::cookie(&next).parse().unwrap());
    }
    tx.commit().await.map_err(|_| BUSY)?;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn external_key_and_account_binding() {
        assert_eq!(parse_key(None), None);
        assert_eq!(parse_key(Some("bad".into())), None);
        assert_eq!(Service::new(None).seal(1, &[1; 20]), Err(BUSY));
        let service = Service::new(parse_key(Some("ab".repeat(32))));
        let sealed = service.seal(1, &[1; 20]).unwrap();
        assert_eq!(service.open(1, &sealed).unwrap(), [1; 20]);
        assert_eq!(service.open(2, &sealed), Err(BUSY));
        assert_eq!(Service::new(Some([2; 32])).open(1, &sealed), Err(BUSY));
    }

    #[test]
    fn qr_code_of_any_address() {
        for (domain, email) in [
            ("a.test".to_owned(), "jo+1@a.test".to_owned()),
            (["d"; 126].join("."), "%".repeat(254)),
        ] {
            let rows = modules(&domain, &email, &"A".repeat(32)).unwrap();
            assert!(rows.iter().all(|row| row.len() == rows.len()));
            assert!(rows[0].starts_with("11111110") && rows[0].ends_with("01111111"));
        }
    }
}
