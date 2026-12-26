//! Authenticate the HTTP sender only. Authorship and recipient authorization
//! require separate checks before any activity can be applied.
mod inbox;
mod proof;

use crate::{
    actors, addresses, database,
    outbound::{Transport, discovery},
};
use axum::{
    Json, Router,
    body::{Body, Bytes, to_bytes},
    extract::State,
    http::{Method, Request, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use proof::Proof;
use sqlx::PgPool;
use std::{
    collections::HashMap,
    env, io,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{Mutex as AsyncMutex, Semaphore};
use zeroize::Zeroizing;

const BUSY: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
const DENIED: StatusCode = StatusCode::UNAUTHORIZED;
const COOLDOWN: Duration = Duration::from_secs(60);
type Key = (String, String);

#[derive(Default)]
struct Refresh {
    attempted: Option<Instant>,
    // Tie a validated response to the observed database key, including
    // first contact (None). A bad signature cannot consume another
    // request's opportunity to verify against the same response.
    candidate: Option<(Option<Key>, Key)>,
    allow_rotation: bool,
}

pub(crate) struct Service {
    pool: PgPool,
    domain: String,
    require_signature: bool,
    wrapping_key: Zeroizing<[u8; 32]>,
    pub(crate) transport: Transport,
    pub(crate) status_cache: crate::statuses::remote::Cache,
    capacity: Semaphore,
    inbox_origins: Mutex<HashMap<String, Arc<Semaphore>>>,
    refreshes: Mutex<HashMap<String, Arc<AsyncMutex<Refresh>>>>,
}

pub(super) fn routes(pool: PgPool, domain: String) -> io::Result<(Router, Option<Arc<Service>>)> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    let required = match env::var("FEDIS_AUTHORIZED_FETCH").as_deref() {
        Err(env::VarError::NotPresent) | Ok("actors") => true,
        Ok("none") => false,
        _ => return Err(invalid()),
    };
    let Some(key) = wrapping_key()? else {
        return Ok((Router::new(), None));
    };
    #[cfg(not(all(test, unix)))]
    let transport = Transport::new(Default::default());
    #[cfg(all(test, unix))]
    let transport = crate::outbound::tests::pair::reachable();
    Ok(build(pool, domain, key, required, transport))
}

pub(crate) fn wrapping_key() -> io::Result<Option<Zeroizing<[u8; 32]>>> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    let raw = match env::var("FEDIS_ACTOR_KEY") {
        Ok(value) => Zeroizing::new(value),
        Err(env::VarError::NotPresent) => return Ok(None),
        Err(_) => return Err(invalid()),
    };
    let mut key = Zeroizing::new([0; 32]);
    hex::decode_to_slice(raw.as_bytes(), key.as_mut()).map_err(|_| invalid())?;
    Ok(Some(key))
}

#[cfg(test)]
pub(crate) fn router(
    pool: PgPool,
    domain: String,
    wrapping_key: Zeroizing<[u8; 32]>,
    require_signature: bool,
    transport: Transport,
) -> Router {
    let (router, service) = build(pool, domain, wrapping_key, require_signature, transport);
    router.layer(axum::middleware::from_fn_with_state(
        service,
        addresses::negotiate,
    ))
}

pub(crate) fn build(
    pool: PgPool,
    domain: String,
    wrapping_key: Zeroizing<[u8; 32]>,
    require_signature: bool,
    transport: Transport,
) -> (Router, Option<Arc<Service>>) {
    let transport = transport.for_instance(&pool);
    let service = Arc::new(Service {
        pool,
        domain,
        require_signature,
        wrapping_key,
        transport,
        status_cache: Default::default(),
        capacity: Semaphore::new(16),
        inbox_origins: Default::default(),
        refreshes: Default::default(),
    });
    let actor = get(handle).head(|| async { StatusCode::METHOD_NOT_ALLOWED });
    let router = Router::new()
        .route("/actor", actor.clone())
        .route("/users/{name}", actor.clone())
        .route("/users/{name}/statuses/{id}", actor.clone())
        .route("/users/{name}/statuses/{id}/quotes/{quote}", actor)
        .route("/inbox", post(handle))
        .route("/actor/inbox", post(handle))
        .route("/users/{name}/inbox", post(handle))
        .with_state(service.clone());
    (router, Some(service))
}

pub(crate) async fn handle(
    State(service): State<Arc<Service>>,
    request: Request<Body>,
) -> Response {
    let result = tokio::time::timeout(Duration::from_secs(15), service.process(request)).await;
    let mut response = result.unwrap_or(Err(BUSY)).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

impl Service {
    pub(crate) async fn load_signer(&self, actor: &str) -> Result<actors::Signer, StatusCode> {
        let mut db = self.pool.acquire().await.map_err(|_| BUSY)?;
        crate::database::check_session(&mut db, &self.domain)
            .await
            .map_err(|_| BUSY)?;
        actors::Signer::load(&mut db, actor, &self.wrapping_key)
            .await
            .map_err(|_| BUSY)?
            .ok_or(BUSY)
    }

    /// Look up the people in a private mention that are new to this server.
    /// The post needs all of them, so the first failure ends the search.
    pub(crate) async fn introduce(&self, text: &str) -> bool {
        let search = async {
            let names: Vec<Option<String>> = sqlx::query_scalar(
                "SELECT handle FROM fedis.private_names($1) WHERE account_id IS NULL",
            )
            .bind(text)
            .fetch_all(&self.pool)
            .await
            .ok()?;
            let names: Vec<String> = names.into_iter().collect::<Option<_>>()?;
            if names.len() > 16 {
                return None;
            }
            let signer = self
                .load_signer(&format!("https://{}/actor", self.domain))
                .await
                .ok()?;
            for name in &names {
                discovery::resolve(&self.pool, &self.transport, name, &signer)
                    .await
                    .ok()?;
            }
            Some(())
        };
        tokio::time::timeout(Duration::from_secs(8), search)
            .await
            .is_ok_and(|found| found.is_some())
    }

    async fn process(&self, request: Request<Body>) -> Result<Response, StatusCode> {
        let _slot = self.capacity.try_acquire().map_err(|_| BUSY)?;
        let (request, proof) = self.verify(request).await?;
        if let Some(proof) = &proof
            && request.method() == Method::POST
        {
            // Keep at most four authenticated requests per host in admission.
            // Every live entry owns at least one of the sixteen service slots.
            let permits = {
                let mut origins = self.inbox_origins.lock().map_err(|_| BUSY)?;
                origins.retain(|_, slots| Arc::strong_count(slots) > 1);
                let host = proof.actor.host_str().ok_or(DENIED)?.trim_end_matches('.');
                origins
                    .entry(host.to_owned())
                    .or_insert_with(|| Arc::new(Semaphore::new(4)))
                    .clone()
            };
            let Ok(_origin) = permits.try_acquire_owned() else {
                return Ok(crate::abuse::limited(1));
            };
            return self.accept(&request, proof).await;
        }
        // The signature covers the address that the peer asked for.
        let path = request.uri().path();
        if let Some(name) = path.strip_prefix("/@").filter(|name| !name.contains('/')) {
            // A page has the current handle, which can differ from the identity.
            let identity: Option<String> = sqlx::query_scalar("SELECT fedis.webfinger($1)")
                .bind(name)
                .fetch_one(&self.pool)
                .await
                .map_err(|_| BUSY)?;
            return self.actor(&identity.ok_or(StatusCode::NOT_FOUND)?).await;
        }
        let path = addresses::document(path).unwrap_or_else(|| path.to_owned());
        let uri = format!("https://{}{path}", self.domain);
        if path.contains("/statuses/") {
            let note: Option<String> = sqlx::query_scalar(if path.contains("/quotes/") {
                "SELECT fedis.read_quote_authorization($1,$2)"
            } else {
                "SELECT fedis.read_note($1,$2)"
            })
            .bind(uri)
            .bind(proof.as_ref().map(|p| p.actor.as_str()))
            .fetch_one(&self.pool)
            .await
            .map_err(|_| BUSY)?;
            return Ok((
                [(header::CONTENT_TYPE, "application/activity+json")],
                note.ok_or(StatusCode::NOT_FOUND)?,
            )
                .into_response());
        }
        self.actor(&uri).await
    }

    async fn actor(&self, uri: &str) -> Result<Response, StatusCode> {
        let mut db = self.pool.acquire().await.map_err(|_| BUSY)?;
        let doc = actors::document(&mut db, uri, &self.wrapping_key)
            .await
            .map_err(|_| BUSY)?
            .ok_or(StatusCode::NOT_FOUND)?;
        Ok((
            [(header::CONTENT_TYPE, "application/activity+json")],
            Json(doc),
        )
            .into_response())
    }

    #[cfg(unix)]
    pub(crate) async fn media_signer(&self, request: Request<Body>) -> Result<String, StatusCode> {
        let _slot = self.capacity.try_acquire().map_err(|_| BUSY)?;
        let (_, proof) = self.verify(request).await?;
        Ok(proof.ok_or(DENIED)?.actor.to_string())
    }

    async fn verify(
        &self,
        request: Request<Body>,
    ) -> Result<(Request<Bytes>, Option<Proof>), StatusCode> {
        let post = request.method() == Method::POST;
        let headers = request.headers();
        if request.uri().authority().is_some()
            || request.uri().scheme().is_some()
            || request
                .uri()
                .path_and_query()
                .is_none_or(|target| target.as_str().len() > 8192)
            || headers
                .get(header::HOST)
                .is_none_or(|h| h != self.domain.as_str())
            || headers
                .keys()
                .any(|name| headers.get_all(name).iter().nth(1).is_some())
            || headers
                .iter()
                .map(|(k, v)| k.as_str().len() + v.len())
                .sum::<usize>()
                > 32768
            || headers.contains_key(header::AUTHORIZATION)
            || headers.contains_key(header::CONTENT_ENCODING)
            || headers.contains_key(header::TRAILER)
            || (!post && (headers.contains_key("digest") || headers.contains_key("content-digest")))
        {
            return Err(DENIED);
        }
        let signed = headers.contains_key("signature") || headers.contains_key("signature-input");
        if !signed && (post || self.require_signature) {
            return Err(DENIED);
        }
        let (parts, body) = request.into_parts();
        let body = to_bytes(body, if post { 1024 * 1024 } else { 0 })
            .await
            .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
        let request = Request::from_parts(parts, body);
        let proof = if signed {
            Some(Proof::parse(&request, &self.domain).ok_or(DENIED)?)
        } else {
            None
        };
        database::check(&self.pool, &self.domain)
            .await
            .map_err(|_| BUSY)?;
        if let Some(proof) = &proof {
            self.authenticate(&request, proof).await?;
        }
        Ok((request, proof))
    }

    fn refresh_slot(&self, actor: &str) -> Result<Arc<AsyncMutex<Refresh>>, StatusCode> {
        let mut slots = self.refreshes.lock().unwrap();
        if slots.len() >= 512 {
            slots.retain(|_, entry| {
                Arc::strong_count(entry) > 1
                    || entry
                        .try_lock()
                        .is_ok_and(|s| s.attempted.is_some_and(|t| t.elapsed() < COOLDOWN))
            });
            if slots.len() >= 512 && !slots.contains_key(actor) {
                return Err(BUSY);
            }
        }
        Ok(slots.entry(actor.to_owned()).or_default().clone())
    }

    async fn cached(&self, actor: &str) -> Result<Option<(Key, bool)>, StatusCode> {
        let row: Option<(Option<String>, Option<String>, Option<bool>)> =
            sqlx::query_as("SELECT * FROM fedis.sender_key($1)")
                .bind(actor)
                .fetch_optional(&self.pool)
                .await
                .map_err(|_| BUSY)?;
        match row {
            None => Ok(None),
            Some((Some(id), Some(pem), Some(fresh))) => Ok(Some(((id, pem), fresh))),
            _ => Err(DENIED),
        }
    }

    async fn authenticate(
        &self,
        request: &Request<Bytes>,
        proof: &Proof,
    ) -> Result<(), StatusCode> {
        let permitted = || async {
            self.transport
                .check(
                    &proof.actor,
                    &proof.actor,
                    crate::domain_policy::Operation::Federation,
                )
                .await
                .map_err(|e| {
                    if e == crate::outbound::Error::Denied {
                        DENIED
                    } else {
                        BUSY
                    }
                })
        };
        permitted().await?;
        let actor = proof.actor.as_str();
        let cached = self.cached(actor).await?;
        if let Some((key, true)) = &cached
            && proof.matches(request, key).await?
        {
            return permitted().await;
        }

        // Serialize only misses for the same actor. Recheck after waiting:
        // another request may have already refreshed the persistent key.
        // Keep short key documents separate from full actor refreshes.
        let slot = if proof.key_stub.is_some() {
            self.refresh_slot(&format!("stub:{actor}"))?
        } else {
            self.refresh_slot(actor)?
        };
        let mut state = slot.lock().await;
        let current = self.cached(actor).await?;
        if current != cached
            && let Some((key, true)) = &current
            && proof.matches(request, key).await?
        {
            return permitted().await;
        }
        let recent = state.attempted.is_some_and(|t| t.elapsed() < COOLDOWN);
        let key = if recent {
            let Some((observed, key)) = &state.candidate else {
                return Err(DENIED);
            };
            if observed.as_ref() != current.as_ref().map(|(key, _)| key) {
                return Err(DENIED);
            }
            if proof.matches(request, key).await? {
                key.clone()
            } else if state.allow_rotation {
                self.refresh(request, proof, &mut state, None, false)
                    .await?
            } else {
                return Err(DENIED);
            }
        } else {
            let observed = current.as_ref().map(|(key, _)| key.clone());
            self.refresh(request, proof, &mut state, observed, current.is_none())
                .await?
        };
        permitted().await?;
        if proof.key_stub.is_some() {
            if self.cached(actor).await? != current {
                return Err(BUSY);
            }
            return permitted().await;
        }
        if let Some(((old_id, old_pem), _)) = current {
            let updated: Option<bool> =
                sqlx::query_scalar("SELECT fedis.refresh_sender_key($1,$2,$3,$4,$5)")
                    .bind(actor)
                    .bind(old_id)
                    .bind(old_pem)
                    .bind(&key.0)
                    .bind(&key.1)
                    .fetch_one(&self.pool)
                    .await
                    .map_err(|_| BUSY)?;
            if updated != Some(true) {
                return Err(BUSY);
            }
        } else if self.cached(actor).await?.is_some() {
            return Err(BUSY);
        }
        permitted().await
    }

    async fn refresh(
        &self,
        request: &Request<Bytes>,
        proof: &Proof,
        state: &mut Refresh,
        observed: Option<Key>,
        initial: bool,
    ) -> Result<Key, StatusCode> {
        state.attempted = Some(Instant::now());
        state.candidate = None;
        state.allow_rotation = false;
        let signer = {
            let mut db = self.pool.acquire().await.map_err(|_| BUSY)?;
            actors::Signer::load(
                &mut db,
                &format!("https://{}/actor", self.domain),
                &self.wrapping_key,
            )
            .await
            .map_err(|_| BUSY)?
            .ok_or(BUSY)?
        };
        let key = discovery::sender_key(
            &self.transport,
            &proof.actor,
            proof.key_stub.as_ref(),
            signer,
        )
        .await
        .map_err(|_| DENIED)?;
        state.candidate = Some((observed, key.clone()));
        if !proof.matches(request, &key).await? {
            return Err(DENIED);
        }
        state.allow_rotation = initial;
        Ok(key)
    }
}
