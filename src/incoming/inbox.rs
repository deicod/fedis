use super::{BUSY, Proof, Service, database, discovery};
use axum::{
    body::Bytes,
    http::{Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::Value;
use sqlx::Connection;

impl Service {
    pub(super) async fn accept(
        &self,
        request: &Request<Bytes>,
        proof: &Proof,
    ) -> Result<Response, StatusCode> {
        if !request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok())
            .as_ref()
            .is_some_and(discovery::activity)
        {
            return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }
        let mut conn = self.pool.acquire().await.map_err(|_| BUSY)?;
        database::check_session(&mut conn, &self.domain)
            .await
            .map_err(|_| BUSY)?;
        use crate::abuse::Attempt;
        if let Err(response) = Attempt::new("inbox")
            .check(&mut conn, None, Some(&proof.actor))
            .await
        {
            return Ok(response);
        }
        let body = request.body();
        let Some(mut doc) = activity(body) else {
            return Err(StatusCode::BAD_REQUEST);
        };
        let content = if crate::addresses::identify(&mut doc, &self.domain) {
            doc.to_string().into()
        } else {
            body.clone()
        };
        if doc["type"] == "Flag" {
            let id = doc["id"].as_str().ok_or(StatusCode::BAD_REQUEST)?;
            if doc["actor"] != proof.actor.as_str()
                || !url::Url::parse(id).is_ok_and(|uri| {
                    uri.as_str() == id
                        && uri.origin() == proof.actor.origin()
                        && uri.username().is_empty()
                        && uri.password().is_none()
                })
            {
                return Err(StatusCode::BAD_REQUEST);
            }
            self.transport
                .policy
                .try_read()
                .map_err(|_| BUSY)?
                .check(
                    &proof.actor,
                    &proof.actor,
                    crate::domain_policy::Operation::Report,
                )
                .map_err(|_| super::DENIED)?;
        }
        let target = format!("https://{}{}", self.domain, request.uri());
        let attempt = match doc["type"].as_str() {
            Some("Flag") => Attempt::new("report"),
            Some("Follow") => Attempt::new("follow"),
            Some("Announce") => Attempt::new("post"),
            // Charge the request now. The worker checks content and recipients
            // against the authenticated Note once it has resolved the URI.
            Some("QuoteRequest") if doc["instrument"].is_string() => Attempt::new("post"),
            Some("Create" | "Update" | "QuoteRequest") => {
                let key = if doc["type"] == "QuoteRequest" {
                    "instrument"
                } else {
                    "object"
                };
                let object = &doc[key];
                let tags = &object["tag"];
                let count = tags.as_array().map_or_else(
                    || usize::from(tags["type"] == "Mention"),
                    |list| list.iter().filter(|tag| tag["type"] == "Mention").count(),
                );
                Attempt::post(
                    object["content"].as_str().unwrap_or_default(),
                    count.max(explicit_recipients(&doc, key, proof.actor.as_str())),
                )
            }
            _ => Attempt::new("inbox"),
        };
        if attempt.action != "inbox"
            && let Err(response) = attempt.check(&mut conn, None, Some(&proof.actor)).await
        {
            return Ok(response);
        }
        let mut tx = conn.begin().await.map_err(|_| BUSY)?;
        sqlx::query("SELECT pg_advisory_xact_lock_shared(1178944585,100)")
            .execute(&mut *tx)
            .await
            .map_err(|_| BUSY)?;
        let allowed: bool = sqlx::query_scalar("SELECT fedis.permit_origins($1,$1,$2)")
            .bind(proof.actor.as_str())
            .bind(if doc["type"] == "Flag" {
                "report"
            } else {
                "federation"
            })
            .fetch_one(&mut *tx)
            .await
            .map_err(|_| BUSY)?;
        if !allowed {
            return Err(super::DENIED);
        }
        let accepted: Result<Option<bool>, _> = sqlx::query_scalar(if doc["type"] == "Flag" {
            "SELECT fedis.accept_flag($1,$2,$3,$5)
             WHERE convert_from($4,'UTF8') IS JSON OBJECT WITH UNIQUE KEYS"
        } else {
            "SELECT fedis.accept_inbox($1,$2,$3,$5)
             WHERE convert_from($4,'UTF8') IS JSON OBJECT WITH UNIQUE KEYS"
        })
        .bind(proof.actor.as_str())
        .bind(&proof.key_id)
        .bind(target)
        .bind(body.as_ref())
        .bind(content.as_ref())
        .fetch_optional(&mut *tx)
        .await;
        let accepted = match accepted {
            Ok(value) => value,
            Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("P0429") => {
                return Ok(crate::abuse::limited(60));
            }
            Err(_) => return Err(BUSY),
        };
        match accepted {
            None => Err(StatusCode::BAD_REQUEST),
            Some(false) => Err(StatusCode::NOT_FOUND),
            Some(true) => {
                tx.commit().await.map_err(|_| BUSY)?;
                Ok(StatusCode::ACCEPTED.into_response())
            }
        }
    }
}

// Mirror record_create: only fall back to the envelope when neither
// addressing field occurs on the object. Explicit recipients can trigger
// notifications without a Mention tag or visible handle.
fn explicit_recipients(doc: &Value, key: &str, sender: &str) -> usize {
    let object = &doc[key];
    let source = if object.get("to").is_some() || object.get("cc").is_some() {
        object
    } else {
        doc
    };
    let followers = format!("{sender}/followers");
    let mut recipients = std::collections::HashSet::new();
    for field in [&source["to"], &source["cc"]] {
        let values = field
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(field));
        for address in values.iter().filter_map(Value::as_str) {
            if address != "https://www.w3.org/ns/activitystreams#Public" && address != followers {
                recipients.insert(address);
            }
        }
    }
    recipients.len()
}

// Read only literal ActivityStreams fields. Never expand aliases, load
// contexts or dereference any of the supplied identifiers.
fn activity(body: &[u8]) -> Option<Value> {
    // Limit allocation before building a tree. Count separators even inside
    // strings as a conservative upper bound on collection sizes.
    if body
        .iter()
        .filter(|&&b| matches!(b, b'[' | b'{' | b','))
        .count()
        > 8192
    {
        return None;
    }
    let Ok(Value::Object(doc)) = serde_json::from_slice(body) else {
        return None;
    };
    let identifier = |value: &Value| {
        value
            .as_str()
            .is_some_and(|s| !s.is_empty() && s.len() <= 2048)
    };
    let valid = match doc.get("type").and_then(Value::as_str) {
        Some("QuoteRequest") => {
            doc.get("object").is_some_and(identifier)
                && doc
                    .get("instrument")
                    .is_some_and(|v| identifier(v) || v.get("id").is_some_and(identifier))
        }
        Some("Flag") => {
            let reference = |v: &Value| identifier(v) || v.get("id").is_some_and(identifier);
            doc.get("object").is_some_and(|o| {
                reference(o)
                    || o.as_array()
                        .is_some_and(|a| (1..=21).contains(&a.len()) && a.iter().all(reference))
            })
        }
        Some(
            "Follow" | "Accept" | "Reject" | "Create" | "Update" | "Delete" | "Like" | "Announce"
            | "Undo",
        ) => doc
            .get("object")
            .is_some_and(|o| identifier(o) || o.is_object()),
        _ => false,
    };
    (valid && doc.get("id").is_some_and(identifier) && doc.get("actor").is_some_and(identifier))
        .then_some(Value::Object(doc))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quote_request_admission() {
        let mut doc = serde_json::json!({"id":"https://peer.test/request","type":"QuoteRequest",
            "actor":"https://peer.test/a","object":"https://local.test/post"});
        assert!(activity(doc.to_string().as_bytes()).is_none());
        doc["instrument"] = serde_json::json!("https://peer.test/post");
        assert!(activity(doc.to_string().as_bytes()).is_some());
        doc["instrument"] = serde_json::json!({"id":"https://peer.test/post","type":"Note","to":"https://local.test/b"});
        assert!(activity(doc.to_string().as_bytes()).is_some());
        assert_eq!(
            explicit_recipients(&doc, "instrument", "https://peer.test/a"),
            1
        );
    }
    #[test]
    fn address_only_mentions() {
        let actor = "https://peer.test/users/a";
        let alice = "https://local.test/users/alice";
        let bob = "https://local.test/users/bob";
        let mut doc = serde_json::json!({"object":{"content":"hi"},"to":alice,
            "cc":[alice,bob,format!("{actor}/followers"),"https://www.w3.org/ns/activitystreams#Public"]});
        assert_eq!(explicit_recipients(&doc, "object", actor), 2);
        doc["object"]["cc"] = serde_json::json!([bob]);
        assert_eq!(explicit_recipients(&doc, "object", actor), 1);
        doc["object"]["to"] = serde_json::json!(alice);
        assert_eq!(explicit_recipients(&doc, "object", actor), 2);
    }

    #[test]
    fn bounded_activities() {
        let supported = |bytes: &[u8]| activity(bytes).is_some();
        let doc =
            |object: &str| format!(r#"{{"type":"Create","actor":"a","id":"i","object":{object}}}"#);
        assert!(supported(doc("{}").as_bytes()));
        let flag =
            |n| doc(&serde_json::json!(vec!["uri"; n]).to_string()).replace("Create", "Flag");
        assert!(supported(flag(21).as_bytes()));
        assert!(!supported(flag(22).as_bytes()));
        assert!(!supported(flag(0).as_bytes()));
        assert!(!supported(doc("null").as_bytes()));
        assert!(!supported(
            doc(&format!("{{\"to\":[{}0]}}", "0,".repeat(8192))).as_bytes()
        ));
        assert!(!supported(
            doc(&format!(
                "{{\"to\":{}0{}}}",
                "[".repeat(128),
                "]".repeat(128)
            ))
            .as_bytes()
        ));
        assert!(!supported(
            doc("{}").replace("Create", "Unknown").as_bytes()
        ));
    }
}
