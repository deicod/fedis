//! What an instance says about itself: its name, contact, rules and long
//! texts. Everybody reads them, staff with `manage_instance` change them.
use crate::{
    Instance, search::directory::complete_account, statuses, statuses::error, team, verification,
};
use axum::{
    Json, Router,
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

/// Both long texts fit even if a client escapes every character.
const SETTINGS_BODY: usize = 512 * 1024;
const RULE_BODY: usize = 16 * 1024;

pub(super) fn routes() -> Router<Instance> {
    let reject = || async { (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "GET")]) };
    Router::new()
        .route(
            "/api/v1/instance/rules",
            get(rules).head(reject).fallback(reject),
        )
        .route(
            "/api/v1/instance/extended_description",
            get(|state| text(state, false))
                .head(reject)
                .fallback(reject),
        )
        .route(
            "/api/v1/instance/privacy_policy",
            get(|state| text(state, true)).head(reject).fallback(reject),
        )
        .route(
            "/api/v1/admin/instance",
            get(settings).patch(settings).head(reject),
        )
        .route(
            "/api/v1/admin/rules",
            get(collection).post(collection).head(reject),
        )
        .route(
            "/api/v1/admin/rules/{id}",
            get(item).patch(item).delete(item).head(reject),
        )
}

/// The public settings. `signup` is only true if somebody could sign up now.
pub(super) async fn public(instance: &Instance) -> Result<Value, (StatusCode, Json<Value>)> {
    let mut settings = read(instance, "SELECT fedis.public_instance()").await?;
    if settings["account"].is_object() {
        complete_account(&mut settings["account"]);
    }
    if !instance.passkeys.has_mail() {
        settings["signup"] = json!(false);
    }
    Ok(settings)
}

async fn read(
    instance: &Instance,
    query: &'static str,
) -> Result<Value, (StatusCode, Json<Value>)> {
    let operation = async {
        let mut conn = instance.pool.acquire().await.ok()?;
        crate::database::check_session(&mut conn, &instance.domain)
            .await
            .ok()?;
        let text: String = sqlx::query_scalar(query).fetch_one(&mut *conn).await.ok()?;
        serde_json::from_str(&text).ok()
    };
    tokio::time::timeout(Duration::from_secs(3), operation)
        .await
        .ok()
        .flatten()
        .ok_or((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "Service unavailable"})),
        ))
}

async fn rules(State(instance): State<Instance>) -> Response {
    match public(&instance).await {
        Ok(mut settings) => fresh(settings["rules"].take()),
        Err(failure) => failure.into_response(),
    }
}

async fn text(State(instance): State<Instance>, policy: bool) -> Response {
    let query = if policy {
        "SELECT fedis.public_text(true)"
    } else {
        "SELECT fedis.public_text(false)"
    };
    match read(&instance, query).await {
        Ok(text) => fresh(text),
        Err(failure) => failure.into_response(),
    }
}

fn fresh(body: Value) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

/// JSON that PostgreSQL has written
fn plain(body: String) -> Response {
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_TYPE, "application/json"),
        ],
        body,
    )
        .into_response()
}

/// A missing field stays as it is. `null` is no value for any of them.
fn given<'de, D: Deserializer<'de>, T: Deserialize<'de>>(input: D) -> Result<Option<T>, D::Error> {
    T::deserialize(input).map(Some)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Patch {
    #[serde(default, deserialize_with = "given")]
    title: Option<String>,
    #[serde(default, deserialize_with = "given")]
    description: Option<String>,
    #[serde(default, deserialize_with = "given")]
    extended_description: Option<String>,
    #[serde(default, deserialize_with = "given")]
    privacy_policy: Option<String>,
    #[serde(default, deserialize_with = "given")]
    contact_email: Option<String>,
    #[serde(default, deserialize_with = "given")]
    contact_account: Option<String>,
    #[serde(default, deserialize_with = "given")]
    languages: Option<Vec<String>>,
    #[serde(default, deserialize_with = "given")]
    registrations: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    text: String,
}

/// Trim a text and check its length. Only some texts have several lines.
fn tidy(text: &str, limit: usize, lines: bool) -> Option<String> {
    let text = text.replace("\r\n", "\n");
    let text = text.trim();
    (text.chars().count() <= limit
        && !text
            .chars()
            .any(|c| c.is_control() && !(lines && matches!(c, '\n' | '\t'))))
    .then(|| text.to_owned())
}

/// Something a mail program can write to. Only the relay knows more.
fn mailbox(address: &str) -> bool {
    let plain = |c: char| c.is_ascii_graphic() && !"<>()[],;:\\\"@".contains(c);
    address.split_once('@').is_some_and(|(name, host)| {
        !name.is_empty()
            && name.chars().all(plain)
            && host.contains('.')
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
            && matches!(url::Host::parse(host), Ok(url::Host::Domain(_)))
    })
}

impl Patch {
    fn checked(mut self, domain: &str) -> Option<Self> {
        for (field, limit, lines) in [
            (&mut self.title, 100, false),
            (&mut self.description, 200, true),
            (&mut self.extended_description, 20_000, true),
            (&mut self.privacy_policy, 20_000, true),
            (&mut self.contact_email, 254, false),
        ] {
            if let Some(text) = field {
                *text = tidy(text, limit, lines)?;
            }
        }
        if let Some(address) = &self.contact_email
            && !address.is_empty()
            && !mailbox(address)
        {
            return None;
        }
        if let Some(handle) = &mut self.contact_account {
            *handle = match handle.trim() {
                "" => String::new(),
                named => team::local(named, domain)?,
            };
        }
        if let Some(languages) = &self.languages {
            let mut seen = std::collections::HashSet::new();
            if languages.len() > 10
                || !languages.iter().all(|tag| {
                    statuses::valid_language(tag)
                        && tag.len() <= 35
                        && seen.insert(tag.to_ascii_lowercase())
                })
            {
                return None;
            }
        }
        Some(self)
    }
}

fn invalid() -> Response {
    error(StatusCode::UNPROCESSABLE_ENTITY)
}

fn unavailable() -> Response {
    error(StatusCode::SERVICE_UNAVAILABLE)
}

/// The revision that the page showed. It guards a change of an existing item.
fn revision(headers: &HeaderMap, name: &str, allowed: bool) -> Result<Option<i64>, Response> {
    let mut values = headers.get_all(name).iter();
    match (values.next(), values.next()) {
        (None, _) => Ok(None),
        (Some(value), None) if allowed => value
            .to_str()
            .ok()
            .and_then(statuses::status_id)
            .map(Some)
            .ok_or_else(invalid),
        _ => Err(invalid()),
    }
}

struct Staff {
    digest: Vec<u8>,
    headers: HeaderMap,
    body: axum::body::Bytes,
}

/// Check the bearer before reading its body.
async fn enter(instance: &Instance, request: Request, limit: usize) -> Result<Staff, Response> {
    let scope = if request.method() == Method::GET {
        "admin:read"
    } else {
        "admin:write"
    };
    let (parts, body) = request.into_parts();
    let profile = verification::profile(instance, parts.headers.clone(), &[scope]).await?;
    let limit = if parts.method == Method::GET || parts.method == Method::DELETE {
        0
    } else {
        limit
    };
    let body = tokio::time::timeout(Duration::from_secs(10), to_bytes(body, limit))
        .await
        .map_err(|_| error(StatusCode::REQUEST_TIMEOUT))?
        .map_err(|_| error(StatusCode::PAYLOAD_TOO_LARGE))?;
    Ok(Staff {
        digest: profile.digest.to_vec(),
        headers: parts.headers,
        body,
    })
}

impl Staff {
    fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T, Response> {
        let json = statuses::media_type(&self.headers)
            .is_some_and(|media| media.eq_ignore_ascii_case("application/json"));
        // serde would also read a struct from a list.
        let object = self.body.iter().find(|c| !c.is_ascii_whitespace()) == Some(&b'{');
        (json && object)
            .then(|| serde_json::from_slice(&self.body).ok())
            .flatten()
            .ok_or_else(invalid)
    }
}

type Outcome = (i32, Option<String>);

/// Run one of the staff functions in a transaction of its own and return its JSON.
async fn run(
    instance: &Instance,
    query: sqlx::query::QueryAs<'_, sqlx::Postgres, Outcome, sqlx::postgres::PgArguments>,
) -> Result<String, Response> {
    let operation = async {
        let mut tx = instance.pool.begin().await.map_err(|_| unavailable())?;
        crate::database::check_session(&mut tx, &instance.domain)
            .await
            .map_err(|_| unavailable())?;
        let (code, payload) = query.fetch_one(&mut *tx).await.map_err(|_| unavailable())?;
        let payload = match (code, payload) {
            (200, Some(payload)) if payload != "null" => payload,
            (200, Some(_)) | (404, _) => return Err(error(StatusCode::NOT_FOUND)),
            (409, _) => return Err(error(StatusCode::CONFLICT)),
            (422, _) => return Err(invalid()),
            _ => return Err(error(StatusCode::FORBIDDEN)),
        };
        tx.commit().await.map_err(|_| unavailable())?;
        Ok(payload)
    };
    tokio::time::timeout(Duration::from_secs(3), operation)
        .await
        .map_err(|_| unavailable())?
}

async fn settings(
    State(instance): State<Instance>,
    request: Request,
) -> Result<Response, Response> {
    let read = request.method() == Method::GET;
    let staff = enter(&instance, request, SETTINGS_BODY).await?;
    let expected = revision(&staff.headers, "x-instance-revision", !read)?;
    let mail = instance.passkeys.has_mail();
    let page = if read {
        let query = sqlx::query_as("SELECT 200, fedis.read_instance($1)").bind(staff.digest);
        run(&instance, query).await?
    } else {
        let patch = staff
            .json::<Patch>()?
            .checked(&instance.domain)
            // Nobody could confirm an address.
            .filter(|patch| mail || patch.registrations != Some(true))
            .ok_or_else(invalid)?;
        let query = sqlx::query_as(
            "SELECT * FROM fedis.change_instance($1,jsonb_strip_nulls($2::text::jsonb),$3)",
        )
        .bind(staff.digest)
        .bind(json!(patch).to_string())
        .bind(expected);
        run(&instance, query).await?
    };
    let mut page: Value = serde_json::from_str(&page).map_err(|_| unavailable())?;
    page["mail_delivery"] = json!(mail);
    Ok(fresh(page))
}

async fn collection(
    State(instance): State<Instance>,
    request: Request,
) -> Result<Response, Response> {
    change(instance, None, request).await
}

async fn item(
    State(instance): State<Instance>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, Response> {
    let id = statuses::status_id(&id).ok_or_else(|| error(StatusCode::NOT_FOUND))?;
    change(instance, Some(id), request).await
}

async fn change(
    instance: Instance,
    id: Option<i64>,
    request: Request,
) -> Result<Response, Response> {
    let method = request.method().clone();
    let read = method == Method::GET;
    let staff = enter(&instance, request, RULE_BODY).await?;
    let expected = revision(&staff.headers, "x-rule-revision", !read && id.is_some())?;
    if read {
        let query = sqlx::query_as("SELECT 200, fedis.read_rules($1,$2)")
            .bind(staff.digest)
            .bind(id);
        return run(&instance, query).await.map(plain);
    }
    let text = if method == Method::DELETE {
        None
    } else {
        let text = tidy(&staff.json::<Rule>()?.text, 1000, true).filter(|text| !text.is_empty());
        Some(text.ok_or_else(invalid)?)
    };
    let query = sqlx::query_as("SELECT * FROM fedis.change_rule($1,$2,$3,$4)")
        .bind(staff.digest)
        .bind(id)
        .bind(text)
        .bind(expected);
    run(&instance, query).await.map(plain)
}
