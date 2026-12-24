//! Authenticated, bounded backfill from a verified Mastodon outbox.
use super::{Instance, Service, connection, discovery, status_id};
use crate::{actors::Signer, outbound::Request, statuses::StatusFilter};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use sqlx::Row;
use std::{collections::HashSet, time::Duration};
use tokio::time::timeout;
use url::Url;

const PUBLIC: &str = "https://www.w3.org/ns/activitystreams#Public";

pub(crate) fn public(item: &Value) -> bool {
    addresses_public(item, "to")
}

pub(crate) fn public_or_unlisted(item: &Value) -> bool {
    public(item) || addresses_public(item, "cc")
}

fn addresses_public(item: &Value, field: &str) -> bool {
    (item[field] == PUBLIC
        || item[field]
            .as_array()
            .is_some_and(|targets| targets.iter().any(|v| v == PUBLIC)))
        && item.get("bto").is_none()
        && item.get("bcc").is_none()
}

// Use the status ID on the actor's server, never the Fedis ID or the ID
// of the boosted original. Both Notes and Announce wrappers are anchors.
fn remote_id(actor: &Url, uri: &str) -> Option<i64> {
    let id = uri
        .strip_prefix(actor.as_str())?
        .strip_prefix("/statuses/")?;
    status_id(id.strip_suffix("/activity").unwrap_or(id))
}

fn page_id(collection: &str, raw: &str) -> Option<Option<i64>> {
    let query = raw.strip_prefix(collection)?.strip_prefix('?')?;
    let mut page = false;
    let mut before = None;
    for pair in query.split('&') {
        match pair.split_once('=')? {
            ("page", "true") if !page => page = true,
            ("max_id", value) if before.is_none() => before = Some(status_id(value)?),
            _ => return None,
        }
    }
    page.then_some(before)
}

/// Import older posts for this page of a profile. If the search ends early
/// without a match, return the oldest status it passed. The next page can go
/// on from there.
pub(crate) async fn recent(
    instance: &Instance,
    service: &Service,
    id: i64,
    token: &[u8],
    before: Option<i64>,
    filter: &StatusFilter,
) -> Option<i64> {
    let originals = filter.exclude || filter.media;
    let before = before.unwrap_or(0);
    let mut reached = None;
    let mut claimed = false;
    let _ = timeout(Duration::from_secs(10), async {
        let (uri, anchor, earlier): (Option<String>, Option<String>, Option<i64>) =
            sqlx::query_as("SELECT * FROM fedis.claim_history($1,$2,$3,$4,$5,$6,$7)")
                .bind(id)
                .bind(token)
                .bind(before)
                .bind(originals)
                .bind(filter.media)
                .bind(filter.quotes)
                .bind(filter.replies)
                .fetch_optional(&mut *connection(instance).await.ok()?)
                .await
                .ok()??;
        reached = earlier;
        let actor = discovery::endpoint(&uri?).ok()?;
        claimed = true;
        if actor.query().is_some() || actor.domain() == Some(instance.domain.as_str()) {
            return None;
        }
        let cursor = match anchor {
            None => None,
            Some(uri) => Some(remote_id(&actor, &uri)?),
        };
        let signer = service
            .load_signer(&format!("https://{}/actor", instance.domain))
            .await
            .ok()?;
        History {
            instance,
            service,
            id,
            token,
            actor,
            signer,
        }
        .load(cursor, before, filter, &mut reached)
        .await
    })
    .await;
    if claimed && let Some(oldest) = reached {
        // Without this only the first reader within two minutes can go on.
        let _ = timeout(Duration::from_secs(1), async {
            sqlx::query("SELECT fedis.save_history($1,$2,$3,$4,$5,$6,$7)")
                .bind(id)
                .bind(before)
                .bind(originals)
                .bind(filter.media)
                .bind(filter.quotes)
                .bind(filter.replies)
                .bind(oldest)
                .execute(&mut *connection(instance).await.ok()?)
                .await
                .ok()
        })
        .await;
    }
    reached
}

struct History<'a> {
    instance: &'a Instance,
    service: &'a Service,
    id: i64,
    token: &'a [u8],
    actor: Url,
    signer: Signer,
}

impl History<'_> {
    async fn read(&self, url: &Url) -> Option<Value> {
        // A simultaneous account lookup can hold the origin's only slot.
        // Stay within recent's deadline and retry only local contention.
        loop {
            let request = Request::SignedGet {
                signer: self.signer.clone(),
            };
            match discovery::read(&self.service.transport, url, request).await {
                Err(discovery::Error::Transport(crate::outbound::Error::Busy)) => {
                    tokio::time::sleep(Duration::from_millis(75)).await;
                }
                result => {
                    let mut document = result.ok()?;
                    crate::addresses::identify(&mut document, &self.instance.domain);
                    return Some(document);
                }
            }
        }
    }

    async fn load(
        &self,
        mut cursor: Option<i64>,
        before: i64,
        filter: &StatusFilter,
        reached: &mut Option<i64>,
    ) -> Option<()> {
        let doc = self.read(&self.actor).await?;
        let collection = format!("{}/outbox", self.actor.as_str().trim_end_matches('/'));
        if doc["id"] != self.actor.as_str()
            || doc["outbox"] != collection
            || doc["suspended"] == true
            || !doc["movedTo"].is_null()
        {
            return None;
        }
        // Skip a bounded number of pages containing only filtered activities.
        for _ in 0..3 {
            let address = match cursor {
                Some(n) => format!("{collection}?max_id={n}&page=true"),
                None => format!("{collection}?page=true"),
            };
            let page = self.read(&discovery::endpoint(&address).ok()?).await?;
            if page_id(&collection, page["id"].as_str()?)? != cursor
                || page["partOf"] != collection
                || page["type"] != "OrderedCollectionPage"
            {
                return None;
            }
            let items = page["orderedItems"].as_array()?;
            if items.len() > 20 {
                return None;
            }
            let mut objects = Vec::new();
            let mut groups = Vec::<(String, Vec<usize>)>::new();
            for (index, activity) in items.iter().enumerate() {
                let Some(event) = activity["id"].as_str() else {
                    continue;
                };
                let Some(n) = remote_id(&self.actor, event) else {
                    continue;
                };
                if activity["actor"] != self.actor.as_str()
                    || !public_or_unlisted(activity)
                    || cursor.is_some_and(|before| n >= before)
                    || !event.ends_with("/activity")
                {
                    continue;
                }
                let note = &activity["object"];
                if activity["type"] == "Create"
                    && note["type"] == "Note"
                    && public_or_unlisted(note)
                    && note["attributedTo"] == self.actor.as_str()
                    && note["id"].as_str() == event.strip_suffix("/activity")
                {
                    objects.push(note["id"].as_str()?);
                    let _ = sqlx::query_scalar::<_, Option<i64>>(
                        "SELECT fedis.profile_create($1,$2,$3,$4)",
                    )
                    .bind(self.id)
                    .bind(self.token)
                    .bind(self.actor.as_str())
                    .bind(activity.to_string())
                    .fetch_one(&mut *connection(self.instance).await.ok()?)
                    .await;
                } else if !filter.exclude
                    && !filter.media
                    && activity["type"] == "Announce"
                    && public(activity)
                    && let Some(src) = note.as_str().and_then(|s| discovery::endpoint(s).ok())
                    && let Some(host) = src.domain()
                {
                    objects.push(event);
                    if let Some((_, batch)) = groups.iter_mut().find(|(h, _)| h == host) {
                        batch.push(index)
                    } else {
                        groups.push((host.into(), vec![index]))
                    }
                }
            }
            // The transport admits one regular request per origin. Keep each
            // origin serial, with a small bound across independent origins.
            stream::iter(groups)
                .map(|(_, batch)| async move {
                    let mut authors = HashSet::new();
                    for index in batch {
                        let _ = timeout(
                            Duration::from_secs(4),
                            self.boost(&items[index], &mut authors),
                        )
                        .await;
                    }
                })
                .buffer_unordered(6)
                .collect::<()>()
                .await;
            // Deliveries, imports and cache hits all go through the same
            // visibility and filter checks as the final timeline response.
            if !objects.is_empty() {
                let rows = sqlx::query("SELECT * FROM fedis.history_candidates($1,$2,$3,$4)")
                    .bind(self.id)
                    .bind(self.token)
                    .bind(before)
                    .bind(&objects)
                    .fetch_all(&mut *connection(self.instance).await.ok()?)
                    .await
                    .ok()?;
                let found = filter.clone().batch(&rows, true).ok()?;
                if found.iter().zip(&rows).any(|((_, item), row)| {
                    item.is_some() && !(filter.replies && row.get::<bool, _>("reply"))
                }) {
                    *reached = None;
                    return Some(());
                }
                // Oldest last. A visible status can start the next search.
                if let Some((oldest, _)) = found.last() {
                    *reached = Some(reached.map_or(oldest.get(), |id| id.min(oldest.get())));
                }
            }
            let next = page["next"]
                .as_str()
                .and_then(|raw| page_id(&collection, raw)?)
                .filter(|next| cursor.is_none_or(|n| *next < n))
                .filter(|next| {
                    let last = items.last().and_then(|v| v["id"].as_str());
                    last.and_then(|raw| remote_id(&self.actor, raw)) == Some(*next)
                });
            if next.is_none() {
                // This was the last page.
                *reached = None;
                return Some(());
            }
            cursor = next;
        }
        Some(())
    }

    async fn announce(&self, activity: &Value, create: Option<&Value>) -> Option<String> {
        sqlx::query_scalar("SELECT fedis.profile_announce($1,$2,$3,$4,$5)")
            .bind(self.id)
            .bind(self.token)
            .bind(self.actor.as_str())
            .bind(activity.to_string())
            .bind(create.map(Value::to_string))
            .fetch_one(&mut *connection(self.instance).await.ok()?)
            .await
            .ok()?
    }

    async fn boost(&self, activity: &Value, authors: &mut HashSet<Url>) -> Option<()> {
        if self.announce(activity, None).await? != "fetch" {
            return Some(());
        }
        // An Announce alone is not proof of the contents or authorship.
        // Look up the public Create at the original Mastodon status URL.
        let uri = activity["object"].as_str()?;
        let (author, url) = discovery::boost_source(uri, &self.instance.domain)?;
        let create = self.read(&url).await?;
        let note = &create["object"];
        if create["id"] != url.as_str()
            || create["type"] != "Create"
            || !public(&create)
            || create["actor"] != author.as_str()
            || note["attributedTo"] != author.as_str()
            || note["type"] != "Note"
            || note["id"] != uri
            || !public(note)
        {
            return None;
        }
        let fresh = if authors.contains(&author) {
            None
        } else {
            let (id, handle) = discovery::boost_author(
                &self.instance.pool,
                &self.service.transport,
                &self.instance.domain,
                &author,
                &self.signer,
            )
            .await
            .ok()?;
            authors.insert(author.clone());
            Some(json!({"id":id.to_string(),"acct":handle,"uri":author.as_str()}))
        };
        if self.announce(activity, Some(&create)).await? != "stored" {
            return None;
        }
        if let Some(account) = fresh {
            super::refresh(self.instance, self.service, &account).await;
        }
        Some(())
    }
}

#[test]
fn outbox_cursors_are_canonical_and_actor_bound() {
    let actor = Url::parse("https://peer.test/users/alice").unwrap();
    let collection = "https://peer.test/users/alice/outbox";
    for suffix in ["", "/activity"] {
        assert_eq!(
            remote_id(&actor, &format!("{actor}/statuses/99{suffix}")),
            Some(99)
        );
    }
    assert_eq!(
        remote_id(&actor, "https://peer.test/users/bob/statuses/99"),
        None
    );
    assert_eq!(
        remote_id(&actor, &format!("{actor}/statuses/99?next=123")),
        None
    );
    assert_eq!(
        page_id(collection, &format!("{collection}?max_id=99&page=true")),
        Some(Some(99))
    );
    for raw in [
        "https://other.test/users/alice/outbox?page=true",
        "https://peer.test/users/alice/outbox?page=true&max_id=99&max_id=2",
        "https://peer.test/users/alice/outbox?page=true&max_id=0",
        "https://peer.test/users/alice/outbox?page=true&url=https://other.test/",
    ] {
        assert_eq!(page_id(collection, raw), None);
    }
}
