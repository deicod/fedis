use crate::{
    Instance, database,
    outbound::{Error, Transport},
    statuses::error,
    verification,
};
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, Method, StatusCode as Status, header},
    response::{IntoResponse, Response},
    routing::get,
};
use base64::{
    Engine,
    engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD},
};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305,
    aead::{Aead, Payload},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use url::Url;

const BAD: Status = Status::UNPROCESSABLE_ENTITY;
const BUSY: Status = Status::SERVICE_UNAVAILABLE;

struct Service {
    transport: Transport,
    keys: Option<(XChaCha20Poly1305, String)>,
}

pub(crate) mod delivery;

fn configured_keys() -> Option<(XChaCha20Poly1305, String)> {
    crate::totp::parse_key(std::env::var("FEDIS_PUSH_KEY").ok())
        .zip(std::env::var("FEDIS_VAPID_PUBLIC_KEY").ok())
        .filter(|(_, key)| valid_key(key, &[0; 16]))
        .map(|(key, public)| {
            // Browsers refuse the padding that some generators add.
            let public = public.trim_end_matches('=').to_owned();
            (XChaCha20Poly1305::new(&key.into()), public)
        })
}

/// What instance discovery says about alerts. Empty as long as none can be sent.
#[derive(Clone)]
pub(super) struct Offer(Option<String>);

impl Offer {
    pub(super) fn configured() -> Self {
        Self(configured_keys().map(|(_, public)| public))
    }

    pub(super) fn describe(&self, configuration: &mut Value) {
        if let Some(public) = &self.0 {
            configuration["vapid"] = json!({"public_key": public});
        }
    }
}

const ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
    <rect width="64" height="64" rx="14" fill="#243754"/>
    <path fill="white" d="M17 12h32v9H27v8h17v9H27v15H17z"/>
</svg>"##;

pub(super) fn routes() -> Router<Instance> {
    let keys = configured_keys();
    Router::new()
        .route(
            "/push/icon.svg",
            get(async || ([(header::CONTENT_TYPE, "image/svg+xml")], ICON)),
        )
        .route(
            "/api/v1/push/subscription",
            get(handle).post(handle).put(handle).delete(handle),
        )
        .layer(DefaultBodyLimit::max(16384))
        .layer(Extension(Arc::new(Service {
            transport: Transport::new(Default::default()),
            keys,
        })))
}

#[derive(Deserialize, Serialize)]
struct Device {
    endpoint: String,
    standard: bool,
    keys: Keys,
}
#[derive(Deserialize, Serialize)]
struct Keys {
    auth: String,
    p256dh: String,
}

fn decode(value: &str) -> Result<Vec<u8>, Status> {
    URL_SAFE_NO_PAD
        .decode(value)
        .or_else(|_| URL_SAFE.decode(value))
        .map_err(|_| BAD)
}

fn valid_key(key: &str, auth: &[u8]) -> bool {
    decode(key).is_ok_and(|public| {
        public.len() == 65
            && public[0] == 4
            && auth.len() == 16
            && ece::encrypt(&public, auth, b"validate").is_ok()
    })
}

fn input(headers: &HeaderMap, body: &[u8]) -> Result<Value, Status> {
    match headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
    {
        Some("application/json") => {
            // Value keeps only the last duplicate key. Check both policy paths
            // before a repeated policy or data object can hide a restriction.
            #[derive(Deserialize)]
            struct PolicyFields {
                #[serde(rename = "policy")]
                _policy: Option<serde::de::IgnoredAny>,
                #[serde(rename = "data")]
                _data: Option<NestedPolicy>,
            }
            #[derive(Deserialize)]
            struct NestedPolicy {
                #[serde(rename = "policy")]
                _policy: Option<serde::de::IgnoredAny>,
            }
            let value = serde_json::from_slice(body).map_err(|_| Status::BAD_REQUEST)?;
            serde_json::from_slice::<PolicyFields>(body).map_err(|_| BAD)?;
            Ok(value)
        }
        Some("application/x-www-form-urlencoded") => {
            let mut value = json!({});
            for (name, v) in url::form_urlencoded::parse(body) {
                match name.as_ref() {
                    "subscription[endpoint]" => value["subscription"]["endpoint"] = json!(v),
                    "subscription[standard]" => {
                        value["subscription"]["standard"] = json!(boolean(&v)?)
                    }
                    "subscription[keys][auth]" => value["subscription"]["keys"]["auth"] = json!(v),
                    "subscription[keys][p256dh]" => {
                        value["subscription"]["keys"]["p256dh"] = json!(v)
                    }
                    "policy" | "data[policy]" => {
                        let target = if name == "policy" {
                            &mut value
                        } else {
                            &mut value["data"]
                        };
                        if target.get("policy").is_some() {
                            return Err(BAD);
                        }
                        target["policy"] = json!(v);
                    }
                    name => {
                        if let Some(alert) = name
                            .strip_prefix("data[alerts][")
                            .and_then(|s| s.strip_suffix(']'))
                        {
                            value["data"]["alerts"][alert] = json!(boolean(&v)?);
                        }
                    }
                }
            }
            Ok(value)
        }
        _ => Err(Status::UNSUPPORTED_MEDIA_TYPE),
    }
}
fn boolean(v: &str) -> Result<bool, Status> {
    match v {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err(BAD),
    }
}
fn preferences(value: &Value, op: &str) -> Result<Value, Status> {
    if !value.is_object() {
        return Err(BAD);
    }
    let empty = json!({});
    let data = value.get("data").unwrap_or(&empty);
    if !data.is_object() {
        return Err(BAD);
    }
    let policy = match (value.get("policy"), data.get("policy")) {
        (Some(a), Some(b)) if a != b => return Err(BAD),
        (Some(v), _) | (_, Some(v)) => v.as_str().ok_or(BAD)?,
        (None, None) if op == "POST" => "all",
        (None, None) => return Err(BAD),
    };
    let alerts = data
        .get("alerts")
        .unwrap_or(&empty)
        .as_object()
        .ok_or(BAD)?;
    if !matches!(policy, "all" | "none" | "followed" | "follower")
        || alerts.iter().any(|(name, v)| {
            !v.is_boolean()
                || !matches!(
                    name.as_str(),
                    "mention"
                        | "status"
                        | "reblog"
                        | "follow"
                        | "follow_request"
                        | "favourite"
                        | "poll"
                        | "update"
                        | "severed_relationships"
                        | "moderation_warning"
                        | "annual_report"
                        | "admin.sign_up"
                        | "admin.report"
                        | "quote"
                        | "quoted_update"
                        | "added_to_collection"
                        | "collection_update"
                )
        })
    {
        return Err(BAD);
    }
    Ok(json!({"policy":policy,"alerts":alerts}))
}

fn provider(url: &Url) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    Sha256::digest(url.origin().ascii_serialization()).to_vec()
}

impl Service {
    async fn seal(&self, digest: &[u8], value: Value) -> Result<(Vec<u8>, Vec<u8>), Status> {
        let device: Device = serde_json::from_value(value).map_err(|_| BAD)?;
        if !device.standard
            || !valid_key(&device.keys.p256dh, &decode(&device.keys.auth)?)
            || device.endpoint.contains(['\\', '\r', '\n', '\t'])
            || !device.endpoint.starts_with("https://")
            || device.endpoint[8..].starts_with('/')
            || device
                .endpoint
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(BAD);
        }
        let url = Url::parse(&device.endpoint).map_err(|_| BAD)?;
        let (cipher, _) = self.keys.as_ref().ok_or(BUSY)?;
        self.transport
            .screen_push(&url)
            .await
            .map_err(|e| match e {
                Error::Busy | Error::Timeout => BUSY,
                _ => BAD,
            })?;
        let mut nonce = [0u8; 24];
        getrandom::fill(&mut nonce).map_err(|_| BUSY)?;
        let msg = serde_json::to_vec(&device).map_err(|_| BAD)?;
        let ciphertext = cipher
            .encrypt(
                (&nonce).into(),
                Payload {
                    msg: &msg,
                    aad: digest,
                },
            )
            .map_err(|_| BUSY)?;
        Ok(([nonce.as_slice(), &ciphertext].concat(), provider(&url)))
    }

    fn open(&self, digest: &[u8], sealed: &[u8]) -> Result<Device, Status> {
        let (cipher, _) = self.keys.as_ref().ok_or(BUSY)?;
        let (nonce, msg) = sealed.split_at_checked(24).ok_or(BUSY)?;
        let bytes = cipher
            .decrypt(nonce.into(), Payload { msg, aad: digest })
            .map_err(|_| BUSY)?;
        serde_json::from_slice(&bytes).map_err(|_| BUSY)
    }

    fn response(
        &self,
        digest: &[u8],
        id: i64,
        sealed: &[u8],
        settings: &str,
    ) -> Result<Value, Status> {
        let (_, public) = self.keys.as_ref().ok_or(BUSY)?;
        let device = self.open(digest, sealed)?;
        let data: Value = serde_json::from_str(settings).map_err(|_| BUSY)?;
        Ok(
            json!({"id":id.to_string(),"endpoint":device.endpoint,"standard":true,
            "server_key":public,"alerts":data["alerts"],"policy":data["policy"]}),
        )
    }
}

async fn handle(
    State(instance): State<Instance>,
    Extension(service): Extension<Arc<Service>>,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let profile = verification::profile(&instance, headers.clone(), &["push"]).await?;
    let op = if method == Method::HEAD {
        "GET"
    } else {
        method.as_str()
    };
    // A browser keeps its subscription longer than the bearer that made it.
    let owner: Vec<u8> = sqlx::query_scalar::<_, Option<_>>("SELECT fedis.push_owner($1)")
        .bind(profile.digest.as_slice())
        .fetch_one(&instance.pool)
        .await
        .map_err(|_| error(BUSY))?
        .ok_or_else(|| error(Status::UNAUTHORIZED))?;
    let mut device = None;
    let mut prefs = None;
    if matches!(op, "POST" | "PUT") {
        let mut value = input(&headers, &body).map_err(error)?;
        prefs = Some(preferences(&value, op).map_err(error)?.to_string());
        if op == "POST" {
            device = Some(
                service
                    .seal(&owner, value["subscription"].take())
                    .await
                    .map_err(error)?,
            );
        } else if value.get("subscription").is_some() {
            return Err(error(BAD));
        }
    }
    let busy = |_| error(BUSY);
    let mut conn = instance.pool.acquire().await.map_err(busy)?;
    database::check_session(&mut conn, &instance.domain)
        .await
        .map_err(|_| error(BUSY))?;
    use sqlx::Connection;
    let mut tx = conn.begin().await.map_err(busy)?;
    let (code, id, sealed, settings): (i32, Option<i64>, Option<Vec<u8>>, Option<String>) =
        sqlx::query_as("SELECT * FROM fedis.push_subscription($1,$2,$3,$4::text::jsonb)")
            .bind(profile.digest.as_slice())
            .bind(op)
            .bind(device.as_ref().map(|d| &d.0))
            .bind(prefs)
            .fetch_one(&mut *tx)
            .await
            .map_err(busy)?;
    if code != 200 {
        return Err(error(Status::from_u16(code as u16).unwrap_or(BUSY)));
    }
    if let Some((_, origin)) = device {
        sqlx::query("SELECT fedis.bind_provider($1,$2)")
            .bind(id)
            .bind(origin)
            .execute(&mut *tx)
            .await
            .map_err(busy)?;
    }
    let result = if op == "DELETE" {
        json!({})
    } else {
        service
            .response(
                &owner,
                id.ok_or_else(|| error(BUSY))?,
                &sealed.ok_or_else(|| error(BUSY))?,
                &settings.ok_or_else(|| error(BUSY))?,
            )
            .map_err(error)?
    };
    tx.commit().await.map_err(busy)?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)).into_response())
}

#[cfg(test)]
mod tests;
