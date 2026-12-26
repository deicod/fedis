//! Ways to sign in, signed-in browsers and connected apps of one person.
//! Reading needs the session, every change a login of the last five minutes.
use crate::{Instance, browser, session, verification};
use axum::{
    body::Bytes,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

const DENIED: StatusCode = StatusCode::FORBIDDEN;
const UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
const HOUR: Duration = Duration::from_secs(3600);

// Empty struct variants also reject unknown fields. Unit variants would not.
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    List {},
    NameKey { key: String, name: String },
    RemoveKey { key: String },
    RemoveAuthenticator {},
    RemovePassword {},
    EndBrowser { browser: String },
    EndBrowsers {},
    RevokeApp { app: String, membership: String },
    RevokeApps {},
}

pub(super) async fn handle(
    State(instance): State<Instance>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    let (id, action) = session::json_post::<Action>(&headers, &instance.domain, &body)?;
    let digest = session::digest(&id);
    let web = browser::grant(&headers, &instance.domain)?;
    let web = web.as_deref().map(session::digest);
    let parse = |id: String| id.parse::<i64>().map(Some).map_err(|_| DENIED);
    let (operation, item, member, label) = match action {
        Action::List {} => {
            let read = list(&instance.pool, &id, &digest, web);
            return timely(read).await;
        }
        Action::NameKey { key, name } => ("name_key", parse(key)?, None, label(&name)?),
        Action::RemoveKey { key } => ("remove_key", parse(key)?, None, None),
        Action::RemoveAuthenticator {} => ("remove_authenticator", None, None, None),
        Action::RemovePassword {} => ("remove_password", None, None, None),
        Action::EndBrowser { browser } => ("end_browser", parse(browser)?, None, None),
        Action::EndBrowsers {} => ("end_browsers", None, None, None),
        Action::RevokeApp { app, membership } => {
            ("revoke_app", parse(app)?, parse(membership)?, None)
        }
        Action::RevokeApps {} => ("revoke_apps", None, None, None),
    };
    timely(async {
        let status: i32 = sqlx::query_scalar("SELECT fedis.change_access($1,$2,$3,$4,$5,$6)")
            .bind(&digest)
            .bind(web)
            .bind(operation)
            .bind(item)
            .bind(member)
            .bind(label)
            .fetch_one(&instance.pool)
            .await
            .map_err(|_| UNAVAILABLE)?;
        let status = StatusCode::from_u16(status as u16).map_err(|_| UNAVAILABLE)?;
        Ok((status, [(header::CACHE_CONTROL, "no-store")]).into_response())
    })
    .await
}

async fn timely(
    work: impl Future<Output = Result<Response, StatusCode>>,
) -> Result<Response, StatusCode> {
    tokio::time::timeout(Duration::from_secs(3), work)
        .await
        .map_err(|_| UNAVAILABLE)?
}

/// Nothing but spaces takes the name away again.
fn label(name: &str) -> Result<Option<String>, StatusCode> {
    let name = name.trim();
    if name.chars().count() > 50 || name.chars().any(char::is_control) {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    Ok((!name.is_empty()).then(|| name.to_owned()))
}

async fn list(
    pool: &PgPool,
    id: &str,
    digest: &[u8],
    web: Option<Vec<u8>>,
) -> Result<Response, StatusCode> {
    let mut tx = pool.begin().await.map_err(|_| UNAVAILABLE)?;
    let person = session::current(&mut tx, id).await?.0.ok_or(DENIED)?;
    let answer: Option<String> = sqlx::query_scalar("SELECT fedis.own_access($1,$2,$3)")
        .bind(person)
        .bind(digest)
        .bind(web)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| UNAVAILABLE)?;
    tx.commit().await.map_err(|_| UNAVAILABLE)?;
    // The login belonged to somebody else than the web client and has ended.
    let Some(answer) = answer else {
        return Ok(session::clear(DENIED));
    };
    let headers = [
        (header::CACHE_CONTROL, "no-store"),
        (header::CONTENT_TYPE, "application/json"),
    ];
    Ok((headers, answer).into_response())
}

/// Tell browsers apart by product and system. The full header would identify
/// a device, so only this name is stored.
pub(super) fn browser_name(headers: &HeaderMap) -> Option<String> {
    let agent = headers.get(header::USER_AGENT)?.to_str().ok()?;
    let find = |names: &[(&str, &'static str)]| {
        let found = names.iter().find(|(mark, _)| agent.contains(mark));
        found.map(|(_, name)| *name)
    };
    // Most browsers also claim to be Chrome or Safari, and phones to be a Mac.
    let product = find(&[
        ("Edg", "Edge"),
        ("OPR/", "Opera"),
        ("SamsungBrowser/", "Samsung Internet"),
        ("Firefox/", "Firefox"),
        ("FxiOS/", "Firefox"),
        ("CriOS/", "Chrome"),
        ("Chrome/", "Chrome"),
        ("Safari/", "Safari"),
    ])?;
    let system = find(&[
        ("Android", "Android"),
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Windows", "Windows"),
        ("Mac OS X", "macOS"),
        ("CrOS", "ChromeOS"),
        ("Linux", "Linux"),
    ]);
    Some(match system {
        Some(system) => format!("{product} ({system})"),
        None => product.to_owned(),
    })
}

/// Bearers whose use this process has noted within the current hour.
#[derive(Clone, Default)]
pub(super) struct Uses(Arc<Mutex<(u64, HashSet<[u8; 32]>)>>);

impl Uses {
    fn first(&self, digest: [u8; 32], hour: u64) -> bool {
        let mut noted = self.0.lock().unwrap();
        if noted.0 != hour || noted.1.len() >= 10_000 {
            *noted = (hour, HashSet::new());
        }
        noted.1.insert(digest)
    }

    /// One short write per bearer and hour. After a failure the next use tries
    /// again, so the caller never has to care.
    async fn note(&self, pool: &PgPool, digest: [u8; 32]) {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let hour = now.unwrap_or_default().as_secs() / HOUR.as_secs();
        if !self.first(digest, hour) {
            return;
        }
        let write = sqlx::query("SELECT fedis.note_use($1)")
            .bind(digest.as_slice())
            .execute(pool);
        let written = tokio::time::timeout(Duration::from_millis(500), write).await;
        if !matches!(written, Ok(Ok(_))) {
            self.0.lock().unwrap().1.remove(&digest);
        }
    }

    /// A stream is in use for as long as it stays open.
    pub(super) async fn keep(self, pool: PgPool, digest: [u8; 32]) {
        loop {
            self.note(&pool, digest).await;
            tokio::time::sleep(HOUR).await;
        }
    }
}

pub(super) async fn track(
    State((uses, pool)): State<(Uses, PgPool)>,
    request: Request,
    next: Next,
) -> Response {
    let digest = verification::bearer(request.headers()).map(|t| Sha256::digest(t).into());
    let response = next.run(request).await;
    if let Some(digest) = digest
        && response.status().is_success()
    {
        uses.note(&pool, digest).await;
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let chrome = "AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0";
        for (agent, name) in [
            ("Mozilla/5.0 (X11; Linux x86_64; rv:146.0) Gecko/20100101 Firefox/146.0".into(), "Firefox (Linux)"),
            (format!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) {chrome} Safari/537.36 Edg/143.0"), "Edge (Windows)"),
            (format!("Mozilla/5.0 (Linux; Android 10; K) {chrome} Mobile Safari/537.36"), "Chrome (Android)"),
            (format!("Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) {chrome} Safari/537.36"), "Chrome (ChromeOS)"),
            ("Mozilla/5.0 (iPhone; CPU iPhone OS 18_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Mobile/15E148 Safari/604.1".into(), "Safari (iPhone)"),
            ("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15".into(), "Safari (macOS)"),
            ("Firefox/146.0 192.0.2.7".into(), "Firefox"),
            ("curl/8.17.0".into(), ""),
        ] {
            let headers = HeaderMap::from_iter([(header::USER_AGENT, agent.parse().unwrap())]);
            assert_eq!(browser_name(&headers).unwrap_or_default(), name, "{agent}");
        }
        assert_eq!(browser_name(&HeaderMap::new()), None);
        assert_eq!(label("  Büro \n").unwrap().as_deref(), Some("Büro"));
        assert_eq!(label(" ").unwrap(), None);
        assert!(label(&"é".repeat(50)).is_ok() && label(&"é".repeat(51)).is_err());
        assert!(label("a\0b").is_err());
    }

    #[test]
    fn one_write_per_hour() {
        let uses = Uses::default();
        assert!(uses.first([1; 32], 7) && !uses.first([1; 32], 7));
        assert!(uses.first([2; 32], 7) && uses.first([1; 32], 8));
        for i in 0..20_000_u32 {
            uses.first(Sha256::digest(i.to_be_bytes()).into(), 8);
        }
        assert!(uses.0.lock().unwrap().1.len() <= 10_000);
    }
}
