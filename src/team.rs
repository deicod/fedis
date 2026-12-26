//! Members, roles, exceptions and invitations of one profile. Every action but
//! the inbox needs a complete login within the last five minutes.
use crate::{Instance, addresses, database::permissions, session};
use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use std::collections::HashMap;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Inbox {
        after: Option<String>,
    },
    Accept {
        invitation: String,
    },
    List {
        profile: String,
    },
    Invite {
        profile: String,
        handle: String,
        role: Offer,
        #[serde(default)]
        preview: bool,
    },
    Withdraw {
        profile: String,
        invitation: String,
    },
    Change {
        profile: String,
        membership: String,
        operation: Operation,
        #[serde(default)]
        preview: bool,
    },
    Exception {
        profile: String,
        membership: String,
        permission: String,
        setting: Setting,
        #[serde(default)]
        preview: bool,
    },
    Leave {
        profile: String,
        #[serde(default)]
        preview: bool,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Offer {
    Editor,
    Manager,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    Editor,
    Manager,
    Owner,
    Transfer,
    Remove,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Setting {
    Allow,
    Deny,
    Inherit,
}

/// A member as PostgreSQL describes it. The effective permissions come from here.
#[derive(Deserialize)]
struct Member {
    membership: String,
    role: String,
    exceptions: HashMap<String, bool>,
    #[serde(flatten)]
    rest: serde_json::Map<String, Value>,
}

#[derive(Deserialize)]
struct Roster {
    members: Vec<Member>,
    invitations: Value,
    more: bool,
}

const DENIED: StatusCode = StatusCode::FORBIDDEN;
const UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

/// The database raises its refusals. Whatever else goes wrong can be tried again.
fn refusal(error: sqlx::Error) -> StatusCode {
    match error
        .as_database_error()
        .and_then(|e| e.code())
        .as_deref()
        .unwrap_or_default()
    {
        "P0404" => StatusCode::NOT_FOUND,
        "P0409" => StatusCode::CONFLICT,
        code if code.starts_with("P0") => DENIED,
        _ => UNAVAILABLE,
    }
}

fn number(id: &str) -> Result<i64, StatusCode> {
    id.parse().map_err(|_| DENIED)
}

/// Only people of this instance have a login. `@jo`, `jo` and `jo@one.test` are the same.
pub(crate) fn local(handle: &str, domain: &str) -> Option<String> {
    let handle = handle.trim();
    let handle = handle.strip_prefix('@').unwrap_or(handle);
    let name = match handle.split_once('@') {
        Some((name, host)) if host.eq_ignore_ascii_case(domain) => name,
        Some(_) => return None,
        None => handle,
    }
    .to_ascii_lowercase();
    addresses::handle(&name).then_some(name)
}

impl Member {
    fn permissions(&self) -> Vec<&'static str> {
        permissions::effective(&self.role, &self.exceptions)
    }

    fn reads_private(&self) -> bool {
        self.permissions().contains(&"read_direct")
    }

    fn rights(&self) -> Value {
        json!({"role":self.role, "permissions":self.permissions()})
    }

    fn entry(self) -> Value {
        let mut entry = self.rights();
        entry["membership"] = self.membership.into();
        entry["exceptions"] = json!(self.exceptions);
        entry.as_object_mut().unwrap().extend(self.rest);
        entry
    }
}

/// What a change does to the members it concerns. Whoever may read private
/// messages also reads the earlier ones.
fn compare(before: &[Member], after: &[Member]) -> (Vec<Value>, bool) {
    let mut opens = false;
    let mut changes = vec![];
    for old in before {
        let new = after.iter().find(|m| m.membership == old.membership);
        if new.is_some_and(|new| new.role == old.role && new.exceptions == old.exceptions) {
            continue;
        }
        opens |= !old.reads_private() && new.is_some_and(Member::reads_private);
        changes.push(json!({
            "membership":old.membership, "before":old.rights(), "after":new.map(Member::rights)
        }));
    }
    (changes, opens)
}

fn members(json: &str) -> Result<Vec<Member>, StatusCode> {
    serde_json::from_str(json).map_err(|_| UNAVAILABLE)
}

async fn roster(tx: &mut PgConnection, id: &str, profile: i64) -> Result<Value, StatusCode> {
    let roster: Option<String> = sqlx::query_scalar("SELECT fedis.team_roster($1,$2)")
        .bind(session::digest(id))
        .bind(profile)
        .fetch_one(tx)
        .await
        .map_err(refusal)?;
    let roster: Roster = serde_json::from_str(&roster.ok_or(DENIED)?).map_err(|_| UNAVAILABLE)?;
    let members: Vec<_> = roster.members.into_iter().map(Member::entry).collect();
    Ok(json!({"members":members, "invitations":roster.invitations, "more":roster.more}))
}

#[derive(Default)]
struct Change {
    operation: &'static str,
    /// A membership or an invitation
    target: Option<i64>,
    /// The offered role or the permission
    detail: Option<String>,
    handle: Option<String>,
    choice: Option<bool>,
}

async fn change(
    tx: &mut PgConnection,
    id: &str,
    profile: i64,
    change: Change,
) -> Result<Value, StatusCode> {
    let (item, before, after): (i64, String, String) =
        sqlx::query_as("SELECT item, earlier, later FROM fedis.team_change($1,$2,$3,$4,$5,$6,$7)")
            .bind(session::digest(id))
            .bind(profile)
            .bind(change.operation)
            .bind(change.target)
            .bind(&change.detail)
            .bind(change.handle)
            .bind(change.choice)
            .fetch_one(tx)
            .await
            .map_err(refusal)?;
    let before = members(&before)?;
    let (mut changes, mut opens) = compare(&before, &members(&after)?);
    let detail = change.detail.unwrap_or_default();
    match change.operation {
        // The caller rolls back an exception that this role cannot have.
        "exception" => {
            let member = before.iter().find(|m| m.membership == item.to_string());
            if !member.is_some_and(|m| permissions::adjustable(&m.role, &detail)) {
                return Err(StatusCode::UNPROCESSABLE_ENTITY);
            }
        }
        "invite" => {
            let member = Member {
                membership: String::new(),
                role: detail,
                exceptions: HashMap::new(),
                rest: Default::default(),
            };
            opens = member.reads_private();
            changes = vec![json!({"membership":null, "before":null, "after":member.rights()})];
        }
        _ => {}
    }
    Ok(json!({"id":item.to_string(), "changes":changes, "opens_private_messages":opens}))
}

pub(super) async fn handle(
    State(instance): State<Instance>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<impl axum::response::IntoResponse, StatusCode> {
    let (id, request) = session::json_post::<Request>(&headers, &instance.domain, &body)?;
    let mut tx = instance.pool.begin().await.map_err(|_| UNAVAILABLE)?;
    let (actor, fresh) = session::current(&mut tx, &id).await?;
    let actor = actor.ok_or(DENIED)?;
    if !fresh && !matches!(request, Request::Inbox { .. }) {
        return Err(DENIED);
    }
    let mut trial = false;
    let response: Value = match request {
        Request::Inbox { after } => inbox(&mut tx, actor, after).await?,
        Request::Accept { invitation } => {
            let member: i64 = sqlx::query_scalar("SELECT fedis.accept_invitation($1,$2)")
                .bind(actor)
                .bind(number(&invitation)?)
                .fetch_one(&mut *tx)
                .await
                .map_err(refusal)?;
            if !session::current(&mut tx, &id).await?.1 {
                return Err(DENIED);
            }
            json!({"membership":member.to_string()})
        }
        Request::List { profile } => roster(&mut tx, &id, number(&profile)?).await?,
        Request::Invite {
            profile,
            handle,
            role,
            preview,
        } => {
            trial = preview;
            let role = match role {
                Offer::Editor => "editor",
                Offer::Manager => "manager",
            };
            let wanted = Change {
                operation: "invite",
                detail: Some(role.into()),
                handle: Some(local(&handle, &instance.domain).ok_or(StatusCode::NOT_FOUND)?),
                ..Default::default()
            };
            change(&mut tx, &id, number(&profile)?, wanted).await?
        }
        Request::Withdraw {
            profile,
            invitation,
        } => {
            let wanted = Change {
                operation: "withdraw",
                target: Some(number(&invitation)?),
                ..Default::default()
            };
            change(&mut tx, &id, number(&profile)?, wanted).await?
        }
        Request::Change {
            profile,
            membership,
            operation,
            preview,
        } => {
            trial = preview;
            let wanted = Change {
                operation: match operation {
                    Operation::Editor => "editor",
                    Operation::Manager => "manager",
                    Operation::Owner => "owner",
                    Operation::Transfer => "transfer",
                    Operation::Remove => "remove",
                },
                target: Some(number(&membership)?),
                ..Default::default()
            };
            change(&mut tx, &id, number(&profile)?, wanted).await?
        }
        Request::Exception {
            profile,
            membership,
            permission,
            setting,
            preview,
        } => {
            // An owner can have an exception for every known action.
            if !permissions::adjustable("owner", &permission) {
                return Err(StatusCode::UNPROCESSABLE_ENTITY);
            }
            trial = preview;
            let wanted = Change {
                operation: "exception",
                target: Some(number(&membership)?),
                detail: Some(permission),
                choice: match setting {
                    Setting::Allow => Some(true),
                    Setting::Deny => Some(false),
                    Setting::Inherit => None,
                },
                ..Default::default()
            };
            change(&mut tx, &id, number(&profile)?, wanted).await?
        }
        Request::Leave { profile, preview } => {
            trial = preview;
            let wanted = Change {
                operation: "leave",
                ..Default::default()
            };
            change(&mut tx, &id, number(&profile)?, wanted).await?
        }
    };
    // A preview is the change itself, undone. It cannot differ from the real one.
    if trial {
        tx.rollback().await
    } else {
        tx.commit().await
    }
    .map_err(|_| UNAVAILABLE)?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(response)))
}

async fn inbox(
    tx: &mut PgConnection,
    actor: i64,
    after: Option<String>,
) -> Result<Value, StatusCode> {
    let after = after.as_deref().map(number).transpose()?;
    let rows: Vec<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT id::text, account_id::text, username, role, to_json(expires_at)#>>'{}'
         FROM fedis.invitation_inbox($1) i WHERE i.id > $2 ORDER BY i.id LIMIT 100",
    )
    .bind(actor)
    .bind(after.unwrap_or(0))
    .fetch_all(tx)
    .await
    .map_err(refusal)?;
    let entries = rows
        .into_iter()
        .map(|(id, profile, username, role, expires_at)| {
            json!({
                "id":id, "profile":profile, "username":username,
                "permissions":permissions::effective(&role, &HashMap::new()),
                "role":role, "expires_at":expires_at
            })
        });
    Ok(Value::Array(entries.collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles() {
        for handle in ["jo", "@jo", " @Jo ", "jo@one.test", "@JO@One.Test"] {
            assert_eq!(local(handle, "one.test").as_deref(), Some("jo"), "{handle}");
        }
        for handle in [
            "",
            "@",
            "jo@two.test",
            "@jo@",
            "j o",
            "j\0",
            "jo@one.test@one.test",
        ] {
            assert_eq!(local(handle, "one.test"), None, "{handle}");
        }
    }

    #[test]
    fn comparison() {
        let member = |id: &str, role: &str, exceptions: &[(&str, bool)]| Member {
            membership: id.into(),
            role: role.into(),
            exceptions: exceptions.iter().map(|(p, a)| ((*p).into(), *a)).collect(),
            rest: Default::default(),
        };
        let editor = || vec![member("1", "owner", &[]), member("2", "editor", &[])];
        for (role, exceptions, opens) in [
            ("editor", vec![("read_direct", true)], true),
            ("editor", vec![("send_direct", true)], false),
            ("manager", vec![], true),
            ("manager", vec![("read_direct", false)], false),
        ] {
            let after = [member("1", "owner", &[]), member("2", role, &exceptions)];
            let (changes, opened) = compare(&editor(), &after);
            assert_eq!((changes.len(), opened), (1, opens), "{role} {exceptions:?}");
            assert_eq!(changes[0]["membership"], "2");
            assert!(!compare(&after, &editor()).1);
        }
        assert_eq!(compare(&editor(), &editor()), (vec![], false));
        let (changes, opened) = compare(&editor(), &editor()[..1]);
        assert!(!opened && changes[0]["after"].is_null() && changes.len() == 1);
    }
}
