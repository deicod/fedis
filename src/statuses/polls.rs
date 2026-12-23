use super::*;
use axum::extract::Path;

pub(super) const MAX_OPTIONS: usize = 4;
pub(super) const MAX_OPTION_CHARS: usize = 100;
pub(super) const MIN_EXPIRATION: u32 = 1;
pub(super) const MAX_EXPIRATION: u32 = 2_592_000;

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Spec {
    options: Vec<String>,
    expires_in: u32,
    #[serde(default)]
    multiple: bool,
    #[serde(default)]
    hide_totals: bool,
}

impl Spec {
    pub(super) fn encode(self) -> Option<String> {
        if !(2..=MAX_OPTIONS).contains(&self.options.len())
            || !(MIN_EXPIRATION..=MAX_EXPIRATION).contains(&self.expires_in)
        {
            return None;
        }
        for (index, title) in self.options.iter().enumerate() {
            if title.trim().is_empty()
                || title.contains('\0')
                || title.chars().count() > MAX_OPTION_CHARS
                || self.options[..index]
                    .iter()
                    .any(|other| other.trim() == title.trim())
            {
                return None;
            }
        }
        serde_json::to_string(&self).ok()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ballot {
    choices: Vec<i32>,
}

fn selections(headers: &HeaderMap, body: &[u8]) -> Option<Vec<i32>> {
    let media = headers
        .get(header::CONTENT_TYPE)?
        .to_str()
        .ok()?
        .split(';')
        .next()?
        .trim();
    if media.eq_ignore_ascii_case("application/json")
        && body.iter().find(|c| !c.is_ascii_whitespace()) == Some(&b'{')
    {
        return Some(serde_json::from_slice::<Ballot>(body).ok()?.choices);
    }
    if !media.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        return None;
    }
    url::form_urlencoded::parse(body)
        .map(|(key, value)| {
            if key != "choices[]" {
                return None;
            }
            value.parse().ok()
        })
        .collect()
}

pub(crate) async fn show(
    State(instance): State<Instance>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let digest = if headers.contains_key(header::AUTHORIZATION) {
        Some(
            verification::profile(&instance, headers, &["read", "read:statuses"])
                .await?
                .digest,
        )
    } else {
        None
    };
    respond(instance, raw, digest, None).await
}

pub(crate) async fn vote(
    State(instance): State<Instance>,
    Path(raw): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let profile = verification::profile(&instance, headers.clone(), &["write"]).await?;
    let choices =
        selections(&headers, &body).ok_or_else(|| error(StatusCode::UNPROCESSABLE_ENTITY))?;
    respond(instance, raw, Some(profile.digest), Some(choices)).await
}

async fn respond(
    instance: Instance,
    raw: String,
    digest: Option<[u8; 32]>,
    choices: Option<Vec<i32>>,
) -> Result<Response, Response> {
    let missing = || error(StatusCode::NOT_FOUND);
    let id = status_id(&raw).ok_or_else(missing)?;
    let run = async {
        let mut tx = instance.pool.begin().await?;
        crate::database::check_session(&mut tx, &instance.domain)
            .await
            .map_err(|e| sqlx::Error::Protocol(e.into()))?;
        let token = digest.as_ref().map(|d| d.as_slice());
        if let Some(selected) = choices {
            let post: Option<i64> = sqlx::query_scalar("SELECT fedis.vote($1,$2,$3)")
                .bind(token)
                .bind(id)
                .bind(selected)
                .fetch_one(&mut *tx)
                .await?;
            if post.is_none() {
                return Ok(None);
            }
        }
        let row = sqlx::query("SELECT * FROM fedis.status_lookup(fedis.poll_post($1,$2),$2)")
            .bind(id)
            .bind(token)
            .fetch_optional(&mut *tx)
            .await?;
        let Some(row) = row else { return Ok(None) };
        let Some(mut status) = render(&row, digest.is_some(), false)? else {
            return Ok(None);
        };
        tx.commit().await?;
        Ok::<_, sqlx::Error>(Some(status["poll"].take()))
    };
    match tokio::time::timeout(Duration::from_secs(3), run).await {
        Ok(Ok(Some(payload))) => {
            Ok(([(header::CACHE_CONTROL, "no-store")], Json(payload)).into_response())
        }
        Ok(Ok(None)) => Err(missing()),
        Ok(Err(sqlx::Error::Database(e))) => Err(error(match e.code().as_deref() {
            Some("42501") => StatusCode::FORBIDDEN,
            Some("22023") => StatusCode::UNPROCESSABLE_ENTITY,
            _ => StatusCode::SERVICE_UNAVAILABLE,
        })),
        _ => Err(error(StatusCode::SERVICE_UNAVAILABLE)),
    }
}
