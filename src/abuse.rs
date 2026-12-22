use crate::{Instance, database, statuses::error};
use axum::{
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use std::time::Duration;

pub(crate) struct Attempt<'a> {
    pub action: &'static str,
    pub mentions: usize,
    pub content: Option<&'a str>,
}

impl<'a> Attempt<'a> {
    pub fn new(action: &'static str) -> Self {
        Self {
            action,
            mentions: 0,
            content: None,
        }
    }

    pub fn post(text: &'a str, recipients: usize) -> Self {
        Self {
            action: "post",
            mentions: recipients.max(text.matches('@').count()),
            content: Some(text),
        }
    }

    pub async fn local(self, instance: &Instance, digest: &[u8]) -> Result<(), Response> {
        let busy = || error(StatusCode::SERVICE_UNAVAILABLE);
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut conn = instance.pool.acquire().await.map_err(|_| busy())?;
            database::check_session(&mut conn, &instance.domain)
                .await
                .map_err(|_| busy())?;
            self.check(&mut conn, Some(digest), None).await
        })
        .await
        .map_err(|_| busy())?
    }

    // Autocommit before expensive work. Invalid attempts still consume capacity.
    pub async fn check(
        self,
        db: &mut PgConnection,
        digest: Option<&[u8]>,
        sender: Option<&url::Url>,
    ) -> Result<(), Response> {
        let retry: i32 = sqlx::query_scalar("SELECT fedis.admit($1,$2,$3,$4,$5,$6)")
            .bind(digest)
            .bind(sender.map(url::Url::as_str))
            .bind(
                sender
                    .and_then(url::Url::host_str)
                    .map(|host| host.trim_end_matches('.')),
            )
            .bind(self.action)
            .bind(self.mentions as i32)
            .bind(
                self.content
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| Sha256::digest(s.trim()).to_vec()),
            )
            .fetch_one(db)
            .await
            .map_err(|_| error(StatusCode::SERVICE_UNAVAILABLE))?;
        if retry > 0 {
            if digest.is_none() {
                return Err(limited(retry));
            }
            let mut response = error(StatusCode::TOO_MANY_REQUESTS);
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, retry.into());
            return Err(response);
        }
        Ok(())
    }
}

pub(crate) fn limited(seconds: i32) -> Response {
    let mut response = StatusCode::TOO_MANY_REQUESTS.into_response();
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, seconds.into());
    response
}
