use crate::{Instance, session};
use argon2::{Argon2, PasswordHasher, password_hash::SaltString};
use axum::{
    body::Bytes,
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::sync::Semaphore;
use unicode_normalization::UnicodeNormalization;

const DENIED: StatusCode = StatusCode::FORBIDDEN;
const BUSY: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
const LIMITED: StatusCode = StatusCode::TOO_MANY_REQUESTS;
/// Only for a new password. A login never tells what was wrong.
const UNFIT: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;

#[derive(Clone)]
pub(super) struct Service {
    limits: Arc<Mutex<Limits>>,
    workers: Arc<Semaphore>,
}

impl Default for Service {
    fn default() -> Self {
        Self {
            limits: Default::default(),
            workers: Arc::new(Semaphore::new(2)),
        }
    }
}

#[derive(Default)]
struct Limits {
    sources: HashMap<IpAddr, (Instant, u8)>,
    accounts: HashMap<Vec<u8>, (Instant, u8)>,
}

pub(super) fn admit<K: Eq + std::hash::Hash>(
    entries: &mut HashMap<K, (Instant, u8)>,
    key: K,
    max: u8,
    now: Instant,
) -> Result<(), StatusCode> {
    if entries.len() >= 4096 && !entries.contains_key(&key) {
        entries.retain(|_, (until, _)| *until > now);
        if entries.len() >= 4096 {
            return Err(LIMITED);
        }
    }
    let entry = entries.entry(key).or_insert((now, 0));
    if entry.0 <= now {
        *entry = (now + Duration::from_secs(60), 0);
    }
    if entry.1 >= max {
        return Err(LIMITED);
    }
    entry.1 += 1;
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Stage { password: String },
    Verify { email: String, password: String },
}

fn normalize(password: &str) -> Result<String, StatusCode> {
    let value: String = password.nfc().collect();
    if !(15..=128).contains(&value.chars().count()) {
        return Err(DENIED);
    }
    Ok(value)
}

fn stage(value: &str) -> Result<String, StatusCode> {
    if passwords::analyzer::is_common_password(value)
        || passwords::analyzer::is_common_password(value.to_lowercase())
        || matches!(
            value.to_ascii_lowercase().as_str(),
            "correct horse battery staple" | "passwordpassword" | "password123456789"
        )
    {
        return Err(UNFIT);
    }
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| BUSY)?;
    encode(value, &bytes)
}

// Always use our own bounded parameters, even for malformed database records.
fn encode(value: &str, salt: &[u8]) -> Result<String, StatusCode> {
    let salt = SaltString::encode_b64(salt).map_err(|_| BUSY)?;
    Argon2::default()
        .hash_password(value.as_bytes(), &salt)
        .map(|p| p.to_string())
        .map_err(|_| BUSY)
}

fn verify(value: &str, stored: &str) -> Result<(), StatusCode> {
    // Missing, disabled and staged-only accounts pay the same Argon2 cost.
    let mut salt = [0; 16];
    if let Some(encoded) = stored
        .split('$')
        .nth(4)
        .and_then(|s| SaltString::from_b64(s).ok())
    {
        let _ = encoded.decode_b64(&mut salt);
    }
    let computed = encode(value, &salt)?;
    if bool::from(computed.as_bytes().ct_eq(stored.as_bytes())) {
        Ok(())
    } else {
        Err(DENIED)
    }
}

async fn staging(
    pool: &sqlx::PgPool,
    id: &str,
    encoded: Option<String>,
) -> Result<String, StatusCode> {
    sqlx::query_scalar::<_, Option<String>>("SELECT fedis.stage_password($1,$2)")
        .bind(session::digest(id))
        .bind(encoded)
        .fetch_one(pool)
        .await
        .map_err(|_| BUSY)?
        .ok_or(DENIED)
}

pub(super) async fn handle(
    State(instance): State<Instance>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, StatusCode> {
    let (id, request) = session::json_post::<Request>(&headers, &instance.domain, &body)?;
    let service = &instance.passwords;
    admit(
        &mut service.limits.lock().unwrap().sources,
        peer.ip().to_canonical(),
        30,
        Instant::now(),
    )?;
    let pool = &instance.pool;
    let (login, password, enroll) = match request {
        Request::Stage { password } => (staging(pool, &id, None).await?, password, true),
        Request::Verify { email, password } => {
            if email.len() > 254 || !email.is_ascii() || email.contains('\0') {
                return Err(DENIED);
            }
            // A signed-in person repeats only the own login. begin_mfa checks that.
            let mut connection = pool.acquire().await.map_err(|_| BUSY)?;
            session::current(&mut connection, &id).await?;
            (email.to_ascii_lowercase(), password, false)
        }
    };
    admit(
        &mut service.limits.lock().unwrap().accounts,
        session::digest(&login),
        8,
        Instant::now(),
    )?;
    let password = normalize(&password).map_err(|error| if enroll { UNFIT } else { error })?;
    let permit = service.reserve()?;
    let stored = if enroll {
        None
    } else {
        sqlx::query_scalar::<_, Option<String>>("SELECT fedis.password_hash($1)")
            .bind(&login)
            .fetch_one(pool)
            .await
            .map_err(|_| BUSY)?
    };
    let encoded = tokio::task::spawn_blocking(move || {
        // Cancellation must not free a slot while the blocking job still runs.
        let _permit = permit;
        if enroll {
            stage(&password)
        } else {
            let record = stored.unwrap_or_default();
            verify(&password, &record)?;
            Ok(record)
        }
    })
    .await
    .map_err(|_| BUSY)??;
    if enroll {
        staging(pool, &id, Some(encoded)).await?;
        Ok(StatusCode::NO_CONTENT)
    } else {
        let pending: bool = sqlx::query_scalar("SELECT fedis.begin_mfa($1,$2,$3)")
            .bind(session::digest(&id))
            .bind(login)
            .bind(encoded)
            .fetch_one(pool)
            .await
            .map_err(|_| BUSY)?;
        if !pending {
            return Err(DENIED);
        }
        Ok(StatusCode::ACCEPTED)
    }
}

impl Service {
    fn reserve(&self) -> Result<tokio::sync::OwnedSemaphorePermit, StatusCode> {
        self.workers.clone().try_acquire_owned().map_err(|_| BUSY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_admission() {
        let service = Service::default();
        let first = service.reserve().unwrap();
        let _second = service.clone().reserve().unwrap();
        assert_eq!(service.reserve().unwrap_err(), BUSY);
        drop(first);
        assert!(service.reserve().is_ok());
        let mut entries = HashMap::new();
        let now = Instant::now();
        admit(&mut entries, 1, 1, now).unwrap();
        assert_eq!(admit(&mut entries, 1, 1, now), Err(LIMITED));
        admit(&mut entries, 2, 1, now).unwrap();
        admit(&mut entries, 1, 1, now + Duration::from_secs(60)).unwrap();
    }
    #[test]
    fn policy_and_salts() {
        for length in [14, 15, 128, 129] {
            assert_eq!(
                normalize(&"é".repeat(length)).is_ok(),
                matches!(length, 15 | 128)
            );
        }
        assert_eq!(stage("000000000000000"), Err(UNFIT));
        let a = stage(" this is synthetic ").unwrap();
        assert!(a.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        assert_ne!(a, stage(" this is synthetic ").unwrap());
    }
}
