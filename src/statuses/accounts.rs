//! Accounts as staff see them, in the format of the reference.
use super::{
    reports::{links, means_yes, run},
    *,
};
use crate::pagination::{Cursor, Request};
use axum::extract::{Path, RawQuery};

const READ: [&str; 2] = ["admin:read", "admin:read:accounts"];
const WRITE: [&str; 2] = ["admin:write", "admin:write:accounts"];
const NAMES: [&str; 3] = ["username", "display_name", "by_domain"];
/// Fedis stores no addresses, shows nobody an email and has no such invitations,
/// so nobody is ever found by one of them.
const UNSUPPORTED: [&str; 3] = ["email", "ip", "invited_by"];
/// The reference lets a later one win.
const STATES: [&str; 6] = [
    "active",
    "pending",
    "disabled",
    "sensitized",
    "silenced",
    "suspended",
];
/// Whoever is limited in any way, only in the second version
const RESTRICTED: &str = "restricted";
/// The IDs of the roles that somebody on the staff can have
const STAFF: [&str; 2] = ["1", "2"];

struct Filter {
    /// As sent, for the links
    given: Vec<(String, String)>,
    /// What to look for, as the audit trail keeps it
    wanted: Value,
}

impl Filter {
    /// The first version knows switches and shows active local accounts without
    /// any. The second one names origin and state and shows everybody.
    fn read(query: &str, first: bool) -> Option<Self> {
        let known = |key: &str| {
            NAMES.contains(&key)
                || UNSUPPORTED[..if first { 2 } else { 3 }].contains(&key)
                || if first {
                    STATES.contains(&key) || ["local", "remote", "staff"].contains(&key)
                } else {
                    [
                        "q",
                        "origin",
                        "status",
                        "permissions",
                        "role_ids",
                        "role_ids[]",
                    ]
                    .contains(&key)
                }
        };
        let mut given: Vec<(String, String)> = vec![];
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            if !known(&key) {
                continue;
            }
            if value.contains('\0') || (key != "role_ids[]" && given.iter().any(|g| g.0 == key)) {
                return None;
            }
            given.push((key.into_owned(), value.into_owned()));
        }
        let text = |name: &str| {
            let (_, value) = given.iter().find(|g| g.0 == name)?;
            Some(value.trim()).filter(|value| !value.is_empty())
        };
        let on = |name: &&str| text(name).is_some_and(means_yes);
        let one = |name: &str, of: &[&str]| match text(name) {
            Some(value) => of.contains(&value).then(|| Some(value.to_owned())),
            None => Some(None),
        };

        let (origin, status, staff) = if first {
            let status = STATES.into_iter().rfind(on).unwrap_or("active");
            let origin = if on(&"remote") { "remote" } else { "local" };
            (Some(origin.into()), Some(status.into()), on(&"staff"))
        } else {
            let origin = one("origin", &["local", "remote"])?;
            let status = match text("status") {
                Some(RESTRICTED) => Some(RESTRICTED.to_owned()),
                _ => one("status", &STATES)?,
            };
            (origin, status, text("permissions") == Some("staff"))
        };
        let mut wanted = json!({});
        // A domain says where somebody is from and replaces the origin.
        if let Some(origin) = origin.filter(|_| text("by_domain").is_none()) {
            wanted["origin"] = origin.into();
        }
        if let Some(status) = status {
            wanted["status"] = status.into();
        }
        for name in NAMES {
            let value = text(name).map(|value| match name {
                "username" => value.strip_prefix('@').unwrap_or(value),
                _ => value,
            });
            if let Some(value) = value.filter(|value| !value.is_empty()) {
                wanted[name] = value.into();
            }
        }
        // The start of the handle or of any word in the name, an addition of Fedis
        if let Some(words) = text("q") {
            wanted["q"] = words.into();
        }
        let roles: Vec<&str> = given
            .iter()
            .filter(|(key, value)| key == "role_ids[]" || (key == "role_ids" && !value.is_empty()))
            .map(|(_, value)| value.as_str())
            .collect();
        if staff {
            wanted["roles"] = json!(STAFF);
        } else if !roles.is_empty() {
            wanted["roles"] = json!(
                roles
                    .iter()
                    .filter(|id| STAFF.contains(id))
                    .collect::<Vec<_>>()
            );
        }
        let nobody: Vec<_> = UNSUPPORTED
            .into_iter()
            .filter(|name| text(name).is_some())
            .collect();
        if !nobody.is_empty() {
            wanted["unsupported"] = json!(nobody);
        }
        Some(Self { given, wanted })
    }
}

pub(crate) async fn first_list(
    State(instance): State<Instance>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    page(instance, query, headers, "v1").await
}

pub(crate) async fn list(
    State(instance): State<Instance>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    page(instance, query, headers, "v2").await
}

async fn page(
    instance: Instance,
    query: Option<String>,
    headers: HeaderMap,
    version: &str,
) -> Result<Response, Response> {
    let query = query.unwrap_or_default();
    let invalid = || error(StatusCode::BAD_REQUEST);
    let scan = Request::staff(&query).ok_or_else(invalid)?.single();
    let filter = Filter::read(&query, version == "v1").ok_or_else(invalid)?;
    let profile = verification::profile(&instance, headers, &READ).await?;
    let found = sqlx::query_as("SELECT * FROM fedis.list_accounts($1,$2::text::jsonb,$3,$4,$5,$6)")
        .bind(profile.digest.to_vec())
        .bind(filter.wanted.to_string())
        .bind(scan.above.map_or(0, Cursor::get))
        .bind(scan.below.map(Cursor::get))
        .bind(scan.ascending)
        .bind(scan.limit as i32);
    let page = run(&instance, found).await?;
    let accounts = page.as_array().map_or(&[][..], Vec::as_slice);
    let endpoint = format!("https://{}/api/{version}/admin/accounts", instance.domain);
    let link = links(
        &endpoint,
        &filter.given,
        scan.limit,
        accounts.len() == scan.limit,
        accounts,
    );
    let mut response = ([(header::CACHE_CONTROL, "no-store")], Json(&page)).into_response();
    if let Some(link) = link.and_then(|link| link.parse().ok()) {
        response.headers_mut().insert(header::LINK, link);
    }
    Ok(response)
}

pub(crate) async fn show(
    State(instance): State<Instance>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let id = status_id(&id).ok_or_else(|| error(StatusCode::NOT_FOUND))?;
    let profile = verification::profile(&instance, headers, &READ).await?;
    let found = sqlx::query_as("SELECT * FROM fedis.show_account($1,$2)")
        .bind(profile.digest.to_vec())
        .bind(id);
    let account = run(&instance, found).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(account)).into_response())
}

/// Lift every restriction of one kind.
pub(crate) async fn lift(
    State(instance): State<Instance>,
    Path((id, command)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let missing = || error(StatusCode::NOT_FOUND);
    let command = ["enable", "unsensitive", "unsilence", "unsuspend"]
        .into_iter()
        .find(|known| *known == command)
        .ok_or_else(missing)?;
    let id = status_id(&id).ok_or_else(missing)?;
    let profile = verification::profile(&instance, headers, &WRITE).await?;
    let change = sqlx::query_as("SELECT * FROM fedis.lift_account($1,$2,$3)")
        .bind(profile.digest.to_vec())
        .bind(id)
        .bind(command);
    let account = run(&instance, change).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(account)).into_response())
}
