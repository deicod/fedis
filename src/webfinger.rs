use crate::{Instance, database, web};
use axum::{
    Json,
    extract::{RawQuery, State},
    http::{StatusCode, header},
    response::IntoResponse,
};
use serde_json::{Value, json};
use std::time::Duration;

pub(super) async fn lookup(
    State(instance): State<Instance>,
    RawQuery(query): RawQuery,
    actor_enabled: bool,
) -> Result<impl IntoResponse, StatusCode> {
    let query = query.ok_or(StatusCode::BAD_REQUEST)?;
    let mut resources = url::form_urlencoded::parse(query.as_bytes())
        .filter_map(|(key, value)| (key == "resource").then_some(value));
    let subject = resources.next().ok_or(StatusCode::BAD_REQUEST)?;
    if resources.next().is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let (handle, domain) = subject
        .strip_prefix("acct:")
        .and_then(|value| value.split_once('@'))
        .ok_or(StatusCode::NOT_FOUND)?;
    // A dotted instance name cannot collide with a local user handle.
    let application = actor_enabled && handle == domain && domain.contains('.');
    let user = (1..=30).contains(&handle.len())
        && handle
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_');
    if domain != instance.domain || !(application || user) {
        return Err(StatusCode::NOT_FOUND);
    }

    let lookup = async {
        let mut conn = instance.pool.acquire().await.map_err(|_| ())?;
        database::check_session(&mut conn, &instance.domain)
            .await
            .map_err(|_| ())?;
        if application {
            // Check the same eligibility as GET /actor without provisioning a key.
            return sqlx::query_scalar::<_, String>(
                "SELECT $1::text FROM fedis.local_actor($1, NULL) WHERE application AND handle=$2",
            )
            .bind(format!("https://{domain}/actor"))
            .bind(handle)
            .fetch_optional(&mut *conn)
            .await
            .map_err(|_| ());
        }
        sqlx::query_scalar::<_, Option<String>>("SELECT fedis.webfinger($1)")
            .bind(handle)
            .fetch_one(&mut *conn)
            .await
            .map_err(|_| ())
    };
    let actor = match tokio::time::timeout(Duration::from_secs(3), lookup).await {
        Ok(Ok(Some(actor))) => actor,
        Ok(Ok(None)) => return Err(StatusCode::NOT_FOUND),
        _ => return Err(StatusCode::SERVICE_UNAVAILABLE),
    };
    let page = (!application).then(|| format!("https://{domain}/@{handle}"));
    Ok((
        [
            (header::CONTENT_TYPE, "application/jrd+json"),
            (header::CACHE_CONTROL, "no-store"),
            // Pages of other servers read this in the browser (RFC 7033, section 5).
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        ],
        Json(describe(&subject, domain, &actor, page, web::offered())),
    ))
}

/// `client` tells whether somebody can continue in the browser here.
fn describe(subject: &str, domain: &str, actor: &str, page: Option<String>, client: bool) -> Value {
    let mut links = vec![json!({"rel":"self","type":"application/activity+json","href":actor})];
    let mut answer = json!({ "subject": subject });
    if let Some(page) = page {
        links.push(json!(
            {"rel":"http://webfinger.net/rel/profile-page","type":"text/html","href":page}
        ));
        answer["aliases"] = json!([page, actor]);
        if client {
            // Another server asks where its visitors can follow or answer.
            let open = format!("https://{domain}/authorize_interaction?uri=");
            links.push(json!(
                {"rel":"http://ostatus.org/schema/1.0/subscribe","template":format!("{open}{{uri}}")}
            ));
            links.push(json!(
                {"rel":"https://w3id.org/fep/3b86/Object","template":format!("{open}{{object}}")}
            ));
        }
    }
    answer["links"] = links.into();
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_need_the_client() {
        let templates = |page: Option<&str>, client| {
            let answer = describe(
                "acct:alex@one.test",
                "one.test",
                "https://one.test/users/alex",
                page.map(str::to_owned),
                client,
            );
            answer["links"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|link| {
                    Some((
                        link["rel"].as_str()?.to_owned(),
                        link["template"].as_str()?.to_owned(),
                    ))
                })
                .collect::<Vec<_>>()
        };
        let page = Some("https://one.test/@alex");
        let open = "https://one.test/authorize_interaction?uri=";
        assert_eq!(
            templates(page, true),
            [
                (
                    "http://ostatus.org/schema/1.0/subscribe".into(),
                    format!("{open}{{uri}}")
                ),
                (
                    "https://w3id.org/fep/3b86/Object".into(),
                    format!("{open}{{object}}")
                ),
            ]
        );
        assert!(templates(page, false).is_empty());
        assert!(templates(None, true).is_empty());
    }
}
