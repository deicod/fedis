use super::{Error, Executor};
use crate::{
    actors::Signer,
    addresses,
    domain_policy::Severity,
    outbound::{Request, Transport, discovery},
};
use serde_json::Value;
use std::time::Duration;

pub struct Resolver<'a> {
    pub transport: &'a Transport,
    pub signer: &'a Signer,
    pub executor: &'a Executor,
}

pub(super) fn candidate(term: &str, local: &str) -> bool {
    let handle = term.strip_prefix('@').unwrap_or(term).to_ascii_lowercase();
    discovery::account(&handle, local).is_ok_and(|(_, h)| h.contains('.'))
        || discovery::endpoint(term).is_ok_and(|url| url.domain() != Some(local))
        || addresses::post(term, local).is_some()
        || addresses::guest(term, local).is_some()
}

impl Resolver<'_> {
    /// Resolve a single combined-search result. No slot or I/O when disabled.
    pub async fn search(
        &self,
        digest: &[u8],
        term: &str,
        enabled: bool,
    ) -> Result<Option<Value>, Error> {
        if !enabled {
            return Ok(None);
        }
        let _slot = self.executor.slots.try_acquire().map_err(|_| Error::Busy)?;
        self.fetch(digest, term, false, false).await
    }

    // After any optional network refresh, repeat the visibility and grant
    // checks. A block or revocation during the lookup must win.
    pub(super) async fn fetch_profile(
        &self,
        digest: &[u8],
        term: &str,
        accounts_only: bool,
        following: bool,
        instance: &crate::Instance,
        service: &crate::incoming::Service,
    ) -> Result<Option<Value>, Error> {
        let hit = self.fetch(digest, term, accounts_only, following).await?;
        let Some(account) = hit.as_ref().and_then(|v| v.get("account")) else {
            return Ok(hit);
        };
        crate::profiles::refresh(instance, service, account).await;
        let target = account["id"]
            .as_str()
            .and_then(crate::statuses::status_id)
            .ok_or(Error::Unavailable)?;
        self.result(
            digest,
            Some(target),
            account["uri"].as_str(),
            accounts_only,
            following,
        )
        .await
    }

    // The v1 route already holds a search slot.
    pub(super) async fn fetch(
        &self,
        digest: &[u8],
        term: &str,
        accounts_only: bool,
        following: bool,
    ) -> Result<Option<Value>, Error> {
        // A server that doesn't answer in time has nothing to say, like one that
        // cannot be reached. Clients would repeat anything else.
        tokio::time::timeout(
            Duration::from_secs(12),
            self.lookup(digest, term, accounts_only, following),
        )
        .await
        .unwrap_or(Ok(None))
    }

    async fn lookup(
        &self,
        digest: &[u8],
        term: &str,
        accounts_only: bool,
        following: bool,
    ) -> Result<Option<Value>, Error> {
        let pool = &self.executor.pool;
        let local: Option<String> = sqlx::query_scalar(
            "SELECT domain FROM fedis.instance CROSS JOIN fedis.verify_token($1) v
             WHERE singleton AND v.account_id IS NOT NULL AND v.scopes && ARRAY['read',$2::text]",
        )
        .bind(digest)
        .bind(if accounts_only {
            "read:accounts"
        } else {
            "read:search"
        })
        .fetch_optional(pool)
        .await
        .map_err(|_| Error::Unavailable)?;
        let Some(local) = local else { return Ok(None) };
        if term.len() > 1024 || !candidate(term, &local) {
            return Ok(None);
        }
        if let Some(uri) = addresses::post(term, &local) {
            return self
                .result(digest, None, Some(&uri), accounts_only, following)
                .await;
        }
        if let Some((acct, Some(id))) = addresses::guest(term, &local) {
            if accounts_only {
                return Ok(None);
            }
            let found = sqlx::query_scalar("SELECT fedis.copied_post($1,$2,$3)")
                .bind(digest)
                .bind(id)
                .bind(acct)
                .fetch_one(pool)
                .await
                .map_err(|_| Error::Unavailable)?;
            return self.permitted(found);
        }
        let mut url = discovery::endpoint(term).ok();
        let mut handle = Some(term.strip_prefix('@').unwrap_or(term).to_ascii_lowercase());
        if let Some(url) = &mut url {
            let Some(mut doc) = self.document(url).await else {
                return Ok(None);
            };
            // The page of a profile or post names its document. Only the same
            // server may do so, and what it names must confirm the name.
            if doc["id"].as_str() != Some(url.as_str()) {
                let named = doc["id"]
                    .as_str()
                    .and_then(|id| discovery::endpoint(id).ok());
                let Some(named) = named.filter(|id| id.origin() == url.origin()) else {
                    return Ok(None);
                };
                *url = named;
                match self.document(url).await {
                    Some(named) if named["id"].as_str() == Some(url.as_str()) => doc = named,
                    _ => return Ok(None),
                }
            }
            handle = match doc["type"].as_str() {
                Some("Note" | "Question") if !accounts_only => None,
                _ => {
                    let Some(name) = doc["preferredUsername"].as_str() else {
                        return Ok(None);
                    };
                    Some(format!("{name}@{}", url.domain().unwrap()).to_ascii_lowercase())
                }
            };
        }
        let target = if let Some(address) = handle {
            let Ok(id) = discovery::resolve(pool, self.transport, &address, self.signer).await
            else {
                return Ok(None);
            };
            Some(id)
        } else {
            None
        };
        self.result(
            digest,
            target,
            url.as_ref().map(|u| u.as_str()),
            accounts_only,
            following,
        )
        .await
    }

    async fn document(&self, url: &url::Url) -> Option<Value> {
        discovery::read(
            &self.transport.for_instance(&self.executor.pool),
            url,
            Request::SignedGet {
                signer: self.signer.clone(),
            },
        )
        .await
        .ok()
    }

    async fn result(
        &self,
        digest: &[u8],
        target: Option<i64>,
        uri: Option<&str>,
        accounts_only: bool,
        following: bool,
    ) -> Result<Option<Value>, Error> {
        let pool = &self.executor.pool;
        let found = sqlx::query_scalar("SELECT fedis.resolved_search($1,$2,$3,$4,$5)")
            .bind(digest)
            .bind(target)
            .bind(uri)
            .bind(accounts_only)
            .bind(following)
            .fetch_one(pool)
            .await
            .map_err(|_| Error::Unavailable)?;
        self.permitted(found)
    }

    /// Whatever the domain rules hide stays hidden at any address.
    fn permitted(&self, result: Option<String>) -> Result<Option<Value>, Error> {
        let Some(json) = result else { return Ok(None) };
        let mut value: Value = serde_json::from_str(&json).map_err(|_| Error::Unavailable)?;
        if let Some(account) = value.get_mut("account") {
            super::directory::complete_account(account).ok_or(Error::Unavailable)?;
        }
        let policy = self.transport.policy.try_read().map_err(|_| Error::Busy)?;
        let permitted = |object: &Value| {
            object["uri"]
                .as_str()
                .and_then(|u| discovery::endpoint(u).ok())
                .and_then(|uri| policy.evaluate(&uri).ok())
                .is_some_and(|rule| rule.severity == Severity::Noop)
        };
        // status_batch embeds one shallow quote. Evaluate both under the same policy.
        let outer = value.get("account").unwrap_or(&value["status"]);
        let quoted = &outer["quote"]["quoted_status"];
        Ok((permitted(outer) && (quoted.is_null() || permitted(quoted))).then_some(value))
    }
}
