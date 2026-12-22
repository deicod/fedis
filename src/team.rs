use crate::{Instance, session};
use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header},
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Inbox {
        after: Option<String>,
    },
    Accept {
        invitation: String,
    },
    Invite {
        profile: String,
        recipient: String,
        role: String,
    },
    Change {
        profile: String,
        membership: String,
        operation: String,
    },
}

const DENIED: StatusCode = StatusCode::FORBIDDEN;

pub(super) async fn handle(
    State(instance): State<Instance>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<impl axum::response::IntoResponse, StatusCode> {
    let (id, request) = session::json_post::<Request>(&headers, &instance.domain, &body)?;
    let mut tx = instance
        .pool
        .begin()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let (actor, fresh) = session::current(&mut tx, &id).await?;
    let actor = actor.ok_or(DENIED)?;
    if !fresh && !matches!(request, Request::Inbox { .. }) {
        return Err(DENIED);
    }
    let parse = |s: String| s.parse::<i64>().map_err(|_| DENIED);
    let invite = matches!(request, Request::Invite { .. });
    let response: Value = match request {
        Request::Inbox { after } => {
            let rows: Vec<(String, String, String, String, String)> = sqlx::query_as(
                "SELECT id::text, account_id::text, username, role, expires_at::text
                 FROM fedis.invitation_inbox($1) i WHERE i.id > $2 ORDER BY i.id LIMIT 100",
            )
            .bind(actor)
            .bind(after.map(parse).transpose()?.unwrap_or(0))
            .fetch_all(&mut *tx)
            .await
            .map_err(|_| DENIED)?;
            let entries = rows
                .into_iter()
                .map(|(id, profile, username, role, expires_at)| {
                    json!({
                        "id":id, "profile":profile, "username":username,
                        "role":role, "expires_at":expires_at
                    })
                });
            Value::Array(entries.collect())
        }
        Request::Accept { invitation } => {
            let member: i64 = sqlx::query_scalar("SELECT fedis.accept_invitation($1,$2)")
                .bind(actor)
                .bind(parse(invitation)?)
                .fetch_one(&mut *tx)
                .await
                .map_err(|_| DENIED)?;
            if !session::current(&mut tx, &id).await?.1 {
                return Err(DENIED);
            }
            json!({"membership":member.to_string()})
        }
        Request::Invite {
            profile,
            recipient: target,
            role: operation,
        }
        | Request::Change {
            profile,
            membership: target,
            operation,
        } => {
            let result: i64 = sqlx::query_scalar("SELECT fedis.team_change($1,$2,$3,$4,$5)")
                .bind(session::digest(&id))
                .bind(parse(profile)?)
                .bind(parse(target)?)
                .bind(operation)
                .bind(invite)
                .fetch_one(&mut *tx)
                .await
                .map_err(|_| DENIED)?;
            json!({"id":result.to_string()})
        }
    };
    tx.commit()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(response)))
}
