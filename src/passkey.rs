//! Discoverable passkeys and password second factors. Only the server serializes ceremony
//! state, and only to a short-lived PostgreSQL row tied to the session.
use crate::{Instance, database::applications::random_value, session};
use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection};
use std::{
    collections::VecDeque,
    io,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use webauthn_rs::prelude::*;

mod replacement;
mod signup;

const DENIED: StatusCode = StatusCode::FORBIDDEN;
const UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
const DONE: StatusCode = StatusCode::NO_CONTENT;

#[derive(Clone, Default)]
pub struct LocalMail(Arc<Mutex<VecDeque<(String, String, Instant)>>>);

impl LocalMail {
    pub(super) fn deliver(&self, email: String, proof: String) {
        let mut messages = self.0.lock().unwrap();
        messages.retain(|(to, _, _)| to != &email);
        if messages.len() >= 100 {
            messages.pop_front();
        }
        messages.push_back((email, proof, Instant::now()));
    }
    // A public appeal link request must not replace a recovery proof.
    pub(super) fn deliver_appeal(&self, email: &str, proof: String) {
        self.deliver(format!("appeal:{email}"), proof);
    }
    pub fn take_appeal(&self, email: &str) -> Option<String> {
        self.take(&format!("appeal:{email}"))
    }
    /// Private to the local harness. No reader is mounted on the HTTP service.
    pub fn take(&self, email: &str) -> Option<String> {
        let mut messages = self.0.lock().unwrap();
        let index = messages.iter().position(|(to, _, _)| to == email)?;
        let (_, proof, issued) = messages.remove(index)?;
        (issued.elapsed() < Duration::from_secs(900)).then_some(proof)
    }
}

// One trusted loopback source. Never partition by forwarding headers.
#[derive(Clone, Default)]
pub(super) struct Attempts(Arc<Mutex<VecDeque<(Instant, String)>>>);
impl Attempts {
    pub(super) fn admit(&self, login: &str) -> Result<(), StatusCode> {
        let mut recent = self.0.lock().unwrap();
        recent.retain(|(time, _)| time.elapsed() < Duration::from_secs(60));
        if recent.len() >= 100
            || (!login.is_empty() && recent.iter().filter(|(_, key)| key == login).count() >= 10)
        {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        recent.push_back((Instant::now(), login.to_owned()));
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct Service {
    rp: Webauthn,
    mail: crate::mail::Mail,
    signups: crate::registration::Limit,
    signup_starts: Attempts,
    issuance: Attempts,
    starts: Attempts,
    assertions: Attempts,
}

impl Service {
    pub(super) fn new(domain: &str, mail: crate::mail::Mail) -> io::Result<Self> {
        let invalid = || io::Error::other("invalid relying party");
        let origin = Url::parse(&format!("https://{domain}")).map_err(|_| invalid())?;
        let rp = WebauthnBuilder::new(domain, &origin)
            .and_then(|b| b.timeout(Duration::from_secs(300)).build())
            .map_err(|_| invalid())?;
        Ok(Self {
            rp,
            mail,
            signups: Default::default(),
            signup_starts: Default::default(),
            issuance: Attempts::default(),
            starts: Attempts::default(),
            assertions: Attempts::default(),
        })
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    SignupMail {
        email: String,
    },
    SignupRegister {
        email: String,
        username: String,
        confirmation: String,
    },
    Mail {
        email: String,
        handoff: String,
    },
    Register {
        email: String,
        handoff: Option<String>,
        confirmation: Option<String>,
    },
    Login,
    Replace,
    RegisterKey,
    UseKey,
    Finish {
        credential: Value,
    },
}

fn serialized(value: &impl Serialize) -> Result<String, StatusCode> {
    serde_json::to_string(value).map_err(|_| UNAVAILABLE)
}

pub(super) async fn handle(
    State(instance): State<Instance>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    let (id, request) = session::json_post::<Request>(&headers, &instance.domain, &body)?;
    let service = &instance.passkeys;
    let digest = session::digest(&id);
    let mut tx = instance.pool.begin().await.map_err(|_| UNAVAILABLE)?;
    // Lock a recovering login before taking its challenge. Disablement
    // acquires these locks in the same order.
    let recovering: Option<i64> = if matches!(request, Request::Finish { .. }) {
        sqlx::query_scalar("SELECT fedis.recovery_context($1)")
            .bind(&digest)
            .fetch_one(&mut *tx)
            .await
            .map_err(|_| UNAVAILABLE)?
    } else {
        None
    };
    let (owner, _) = session::current(&mut tx, &id).await?;
    let (options, person, state) = match request {
        Request::SignupMail { email } => {
            if owner.is_some() {
                return Err(DENIED);
            }
            return signup::request(service, tx, &digest, email.to_ascii_lowercase()).await;
        }
        Request::SignupRegister {
            email,
            username,
            confirmation,
        } => {
            if owner.is_some() {
                return Err(DENIED);
            }
            signup::start(
                service,
                &mut tx,
                &digest,
                email.to_ascii_lowercase(),
                username,
                confirmation,
            )
            .await?
        }
        Request::Replace => replacement::start(&mut tx, service, &digest).await?,
        Request::Mail { email, handoff } => {
            if owner.is_some() || email.len() > 254 {
                return Err(DENIED);
            }
            service.issuance.admit(&email)?;
            let proof = random_value().map_err(|_| UNAVAILABLE)?;
            let deliver: bool = sqlx::query_scalar("SELECT fedis.send_confirmation($1,$2,$3,$4)")
                .bind(&digest)
                .bind(&email)
                .bind(session::digest(&handoff))
                .bind(session::digest(&proof))
                .fetch_one(&mut *tx)
                .await
                .map_err(|_| DENIED)?;
            service
                .mail
                .commit(tx, "enroll", email, proof, Some(&digest), deliver)
                .await?;
            return Ok(DONE.into_response());
        }
        Request::Register {
            email,
            handoff,
            confirmation,
        } => {
            if email.len() > 254 {
                return Err(DENIED);
            }
            service.starts.admit(&email)?;
            let (user, handle, exclude): (i64, String, Vec<Vec<u8>>) = sqlx::query_as(
                "SELECT person, handle, exclusions FROM fedis.registration_target($1,$2,$3,$4)",
            )
            .bind(&digest)
            .bind(&email)
            .bind(handoff.as_deref().map(session::digest))
            .bind(confirmation.as_deref().map(session::digest))
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
            if exclude.len() >= 10 {
                return Err(DENIED);
            }
            let (options, state) = registration_options(
                service,
                handle.parse().map_err(|_| DENIED)?,
                &email,
                exclude,
            )?;
            (options, Some(user), serialized(&state)?)
        }
        Request::RegisterKey | Request::UseKey => {
            let enrolling = matches!(request, Request::RegisterKey);
            let ctx = security_context(&mut tx, &digest, enrolling).await?;
            service.starts.admit(&ctx.handle)?;
            let (options, state) = if enrolling {
                if ctx.exclusions.len() >= 10 {
                    return Err(DENIED);
                }
                let (options, state) = service
                    .rp
                    .start_securitykey_registration(
                        ctx.handle.parse().map_err(|_| DENIED)?,
                        &ctx.login,
                        &ctx.login,
                        Some(ctx.exclusions),
                        None,
                        None,
                    )
                    .map_err(|_| DENIED)?;
                let mut options = json!(options);
                // Chromium refuses to protect a credential by a verification that
                // is only preferred. A second factor needs none.
                let extensions = &mut options["publicKey"]["extensions"];
                for wish in [
                    "credentialProtectionPolicy",
                    "enforceCredentialProtectionPolicy",
                ] {
                    extensions.as_object_mut().ok_or(UNAVAILABLE)?.remove(wish);
                }
                (options, SecurityState::Register(state))
            } else {
                if ctx.materials.is_empty() {
                    return Err(DENIED);
                }
                let keys = ctx
                    .materials
                    .iter()
                    .map(|m| serde_json::from_str(m))
                    .collect::<Result<Vec<SecurityKey>, _>>()
                    .map_err(|_| DENIED)?;
                let (options, state) = service
                    .rp
                    .start_securitykey_authentication(&keys)
                    .map_err(|_| DENIED)?;
                (json!(options), SecurityState::Login(state, ctx.materials))
            };
            (options, Some(ctx.person), state.encode()?)
        }
        Request::Login => {
            service.starts.admit("")?;
            let (options, state) = service
                .rp
                .start_discoverable_authentication()
                .map_err(|_| DENIED)?;
            (json!(options), None, serialized(&state)?)
        }
        Request::Finish { credential } => {
            let (person, state, deadline): (Option<i64>, String, i64) =
                sqlx::query_as("SELECT * FROM fedis.take_ceremony($1,$2)")
                    .bind(&digest)
                    .bind(&instance.domain)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(|_| DENIED)?
                    .ok_or(DENIED)?;
            // Keep the challenge consumed on a rejected response. Roll back
            // any counter, factor or session changes made by verification.
            let mut attempt = tx.begin().await.map_err(|_| UNAVAILABLE)?;
            let mut notice = None;
            let result = match person {
                Some(user) if state.starts_with("replace:") => {
                    if recovering == Some(user) {
                        replacement::finish(
                            &mut attempt,
                            &instance,
                            &digest,
                            user,
                            &state[8..],
                            credential,
                        )
                        .await
                        .map(|(response, pending)| {
                            notice = pending;
                            response
                        })
                    } else {
                        Err(DENIED)
                    }
                }
                Some(user) if state.starts_with("key:") => {
                    finish_key(&mut attempt, &instance, &id, user, &state[4..], credential).await
                }
                Some(user) => {
                    register(
                        &mut attempt,
                        service,
                        &digest,
                        user,
                        owner.is_none(),
                        &state,
                        credential,
                    )
                    .await
                }
                None if state.starts_with("signup:") => {
                    signup::finish(service, &mut attempt, &digest, &state[7..], credential).await
                }
                None => login(&mut attempt, service, &id, &state, credential).await,
            };
            let valid = result.is_ok()
                && sqlx::query_scalar::<_, bool>(
                    "SELECT extract(epoch FROM clock_timestamp()) * 1000000 < $1::bigint",
                )
                .bind(deadline)
                .fetch_one(&mut *attempt)
                .await
                .map_err(|_| UNAVAILABLE)?;
            if valid {
                attempt.commit().await.map_err(|_| UNAVAILABLE)?;
            } else {
                attempt.rollback().await.map_err(|_| UNAVAILABLE)?;
            }
            tx.commit().await.map_err(|_| UNAVAILABLE)?;
            if !valid {
                return Err(DENIED);
            }
            if let Some(notice) = notice {
                notice.deliver(&instance).await;
            }
            return result;
        }
    };
    sqlx::query("SELECT fedis.start_ceremony($1,$2,$3,$4)")
        .bind(&digest)
        .bind(person)
        .bind(&instance.domain)
        .bind(state)
        .execute(&mut *tx)
        .await
        .map_err(|_| UNAVAILABLE)?;
    tx.commit().await.map_err(|_| UNAVAILABLE)?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(options)).into_response())
}

fn registration_options(
    service: &Service,
    handle: Uuid,
    email: &str,
    exclude: Vec<Vec<u8>>,
) -> Result<(Value, PasskeyRegistration), StatusCode> {
    let (options, state) = service
        .rp
        .start_passkey_registration(handle, email, email, Some(exclude))
        .map_err(|_| DENIED)?;
    let mut options = json!(options);
    // Require a discoverable credential for the username-free login.
    let selection = &mut options["publicKey"]["authenticatorSelection"];
    selection["residentKey"] = json!("required");
    selection["requireResidentKey"] = json!(true);
    Ok((options, state))
}

fn verified_registration(
    service: &Service,
    state: &PasskeyRegistration,
    credential: Value,
) -> Result<Passkey, StatusCode> {
    let response: RegisterPublicKeyCredential =
        serde_json::from_value(credential).map_err(|_| DENIED)?;
    let key = service
        .rp
        .finish_passkey_registration(&response, state)
        .map_err(|_| DENIED)?;
    if response.type_ != "public-key"
        || &response.raw_id != key.cred_id()
        || response
            .extensions
            .cred_props
            .is_some_and(|p| p.rk == Some(false))
    {
        return Err(DENIED);
    }
    Ok(key)
}

async fn register(
    db: &mut PgConnection,
    service: &Service,
    digest: &[u8],
    user: i64,
    bootstrap: bool,
    state: &str,
    credential: Value,
) -> Result<Response, StatusCode> {
    let state = serde_json::from_str(state).map_err(|_| DENIED)?;
    let key = verified_registration(service, &state, credential)?;
    let saved: bool = sqlx::query_scalar("SELECT fedis.store_passkey($1,$2,$3,$4)")
        .bind(digest)
        .bind(user)
        .bind(key.cred_id())
        .bind(serialized(&key)?)
        .fetch_one(db)
        .await
        .map_err(|_| DENIED)?;
    if !saved {
        return Err(DENIED);
    }
    Ok(if bootstrap {
        session::clear(DONE)
    } else {
        DONE.into_response()
    })
}

fn verify_assertion(
    service: &Service,
    response: &PublicKeyCredential,
    state: DiscoverableAuthentication,
    key: &mut Passkey,
) -> Result<bool, StatusCode> {
    let verified = service
        .rp
        .finish_discoverable_authentication_v2(response, state, &*key)
        .map_err(|_| DENIED)?;
    if !verified.user_verified() {
        return Err(DENIED);
    }
    key.update_credential(&verified).ok_or(DENIED)
}

async fn login(
    db: &mut PgConnection,
    service: &Service,
    id: &str,
    state: &str,
    credential: Value,
) -> Result<Response, StatusCode> {
    let response = assertion(credential)?;
    let (handle, credential_id) = service
        .rp
        .identify_discoverable_authentication(&response)
        .map_err(|_| DENIED)?;
    service.assertions.admit(&handle.to_string())?;
    let (user, material): (i64, String) = sqlx::query_as("SELECT * FROM fedis.login_key($1,$2)")
        .bind(handle.to_string())
        .bind(credential_id)
        .fetch_optional(&mut *db)
        .await
        .map_err(|_| DENIED)?
        .ok_or(DENIED)?;
    let mut key: Passkey = serde_json::from_str(&material).map_err(|_| DENIED)?;
    let state = serde_json::from_str(state).map_err(|_| DENIED)?;
    if verify_assertion(service, &response, state, &mut key)? {
        sqlx::query("SELECT fedis.update_passkey($1,$2,$3)")
            .bind(user)
            .bind(credential_id)
            .bind(serialized(&key)?)
            .execute(&mut *db)
            .await
            .map_err(|_| DENIED)?;
    }
    let rotated = session::authenticate(db, id, user, session::Authentication::VerifiedPasskey)
        .await?
        .ok_or(DENIED)?;
    Ok((DONE, [(header::SET_COOKIE, session::cookie(&rotated))]).into_response())
}

fn assertion(credential: Value) -> Result<PublicKeyCredential, StatusCode> {
    let response: PublicKeyCredential = serde_json::from_value(credential).map_err(|_| DENIED)?;
    let client: Value =
        serde_json::from_slice(&response.response.client_data_json).map_err(|_| DENIED)?;
    if response.type_ != "public-key" || client["crossOrigin"] == true {
        return Err(DENIED);
    }

    Ok(response)
}

struct SecurityContext {
    person: i64,
    login: String,
    handle: String,
    exclusions: Vec<Vec<u8>>,
    materials: Vec<String>,
}

async fn security_context(
    db: &mut PgConnection,
    digest: &[u8],
    enrolling: bool,
) -> Result<SecurityContext, StatusCode> {
    let (person, login, handle, exclusions, materials) =
        sqlx::query_as("SELECT * FROM fedis.security_context($1,$2)")
            .bind(digest)
            .bind(enrolling)
            .fetch_optional(db)
            .await
            .map_err(|_| UNAVAILABLE)?
            .ok_or(DENIED)?;
    Ok(SecurityContext {
        person,
        login,
        handle,
        exclusions,
        materials,
    })
}

#[derive(Serialize, Deserialize)]
enum SecurityState {
    Register(SecurityKeyRegistration),
    Confirm(SecurityKeyAuthentication, Box<SecurityKey>),
    Login(SecurityKeyAuthentication, Vec<String>),
}
impl SecurityState {
    fn encode(&self) -> Result<String, StatusCode> {
        // Distinguish from the existing untagged JSON passkey ceremonies.
        Ok(format!("key:{}", serialized(self)?))
    }
}

async fn finish_key(
    db: &mut PgConnection,
    instance: &Instance,
    id: &str,
    user: i64,
    state: &str,
    credential: Value,
) -> Result<Response, StatusCode> {
    let service = &instance.passkeys;
    let digest = session::digest(id);
    let state: SecurityState = serde_json::from_str(state).map_err(|_| DENIED)?;
    let enrolling = !matches!(state, SecurityState::Login(..));
    let ctx = security_context(db, &digest, enrolling).await?;
    if ctx.person != user {
        return Err(DENIED);
    }
    service.assertions.admit(&ctx.handle)?;
    let (auth, mut key, response) = match state {
        SecurityState::Register(reg) => {
            let response: RegisterPublicKeyCredential =
                serde_json::from_value(credential).map_err(|_| DENIED)?;
            let key = service
                .rp
                .finish_securitykey_registration(&response, &reg)
                .map_err(|_| DENIED)?;
            if response.type_ != "public-key" || &response.raw_id != key.cred_id() {
                return Err(DENIED);
            }
            // Registration without attestation needs a signature before activation.
            let (options, auth) = service
                .rp
                .start_securitykey_authentication(std::slice::from_ref(&key))
                .map_err(|_| DENIED)?;
            sqlx::query("SELECT fedis.start_ceremony($1,$2,$3,$4)")
                .bind(&digest)
                .bind(user)
                .bind(&instance.domain)
                .bind(SecurityState::Confirm(auth, Box::new(key)).encode()?)
                .execute(db)
                .await
                .map_err(|_| UNAVAILABLE)?;
            return Ok(([(header::CACHE_CONTROL, "no-store")], Json(options)).into_response());
        }
        SecurityState::Confirm(auth, key) => (auth, *key, assertion(credential)?),
        SecurityState::Login(auth, materials) => {
            let response = assertion(credential)?;
            // Reject a removed or changed credential, including a newer counter.
            let key = materials
                .iter()
                .filter(|m| ctx.materials.contains(m))
                .filter_map(|m| serde_json::from_str::<SecurityKey>(m).ok())
                .find(|key| key.cred_id() == &response.raw_id)
                .ok_or(DENIED)?;
            (auth, key, response)
        }
    };
    let verified = service
        .rp
        .finish_securitykey_authentication(&response, &auth)
        .map_err(|_| DENIED)?;
    let changed = key.update_credential(&verified).ok_or(DENIED)?;
    if enrolling {
        let saved: bool = sqlx::query_scalar("SELECT fedis.store_security_key($1,$2,$3,$4)")
            .bind(&digest)
            .bind(user)
            .bind(key.cred_id())
            .bind(serialized(&key)?)
            .fetch_one(db)
            .await
            .map_err(|_| DENIED)?;
        if !saved {
            return Err(DENIED);
        }
        return Ok(DONE.into_response());
    }
    if changed {
        sqlx::query("SELECT fedis.update_passkey($1,$2,$3)")
            .bind(user)
            .bind(key.cred_id())
            .bind(serialized(&key)?)
            .execute(&mut *db)
            .await
            .map_err(|_| DENIED)?;
    }
    if security_context(db, &digest, false).await?.person != user {
        return Err(DENIED);
    }
    let rotated = session::authenticate(
        db,
        id,
        user,
        session::Authentication::PasswordAndSecurityKey,
    )
    .await?
    .ok_or(DENIED)?;
    Ok((DONE, [(header::SET_COOKIE, session::cookie(&rotated))]).into_response())
}
