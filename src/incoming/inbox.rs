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
        let body = request.body();
        if !supported(body) {
            return Err(StatusCode::BAD_REQUEST);
        }
        let target = format!("https://{}{}", self.domain, request.uri());
        let mut conn = self.pool.acquire().await.map_err(|_| BUSY)?;
        database::check_session(&mut conn, &self.domain)
            .await
            .map_err(|_| BUSY)?;
        let mut tx = conn.begin().await.map_err(|_| BUSY)?;
        let accepted: Option<bool> = sqlx::query_scalar(
            "SELECT fedis.accept_inbox($1,$2,$3,$4)
             WHERE convert_from($4,'UTF8') IS JSON OBJECT WITH UNIQUE KEYS",
        )
        .bind(proof.actor.as_str())
        .bind(&proof.key_id)
        .bind(target)
        .bind(body.as_ref())
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| BUSY)?;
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

// Read only literal ActivityStreams fields. Never expand aliases, load
// contexts or dereference any of the supplied identifiers.
fn supported(body: &[u8]) -> bool {
    // Limit allocation before building a tree. Count separators even inside
    // strings as a conservative upper bound on collection sizes.
    if body
        .iter()
        .filter(|&&b| matches!(b, b'[' | b'{' | b','))
        .count()
        > 8192
    {
        return false;
    }
    let Ok(Value::Object(doc)) = serde_json::from_slice(body) else {
        return false;
    };
    let identifier = |value: &Value| {
        value
            .as_str()
            .is_some_and(|s| !s.is_empty() && s.len() <= 2048)
    };
    matches!(
        doc.get("type").and_then(Value::as_str),
        Some(
            "Follow"
                | "Accept"
                | "Reject"
                | "Create"
                | "Update"
                | "Delete"
                | "Like"
                | "Announce"
                | "Undo"
        )
    ) && doc.get("id").is_some_and(identifier)
        && doc.get("actor").is_some_and(identifier)
        && doc
            .get("object")
            .is_some_and(|o| identifier(o) || o.is_object())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_activities() {
        let doc =
            |object: &str| format!(r#"{{"type":"Create","actor":"a","id":"i","object":{object}}}"#);
        assert!(supported(doc("{}").as_bytes()));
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
