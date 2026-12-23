//! Authenticated, bounded backfill from a verified Mastodon outbox.
use super::{Instance, Service, connection, discovery, status_id};
use crate::{actors::Signer, outbound::Request, statuses::StatusFilter};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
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

pub(crate) async fn recent(
    instance: &Instance,
    service: &Service,
    id: i64,
    token: &[u8],
    before: Option<i64>,
    filter: &StatusFilter,
) {
    let originals = filter.exclude || filter.media;
    let _ = timeout(Duration::from_secs(10), async {
        let (uri, anchor): (String, Option<String>) =
            sqlx::query_as("SELECT * FROM fedis.claim_history($1,$2,$3,$4,$5,$6)")
                .bind(id)
                .bind(token)
                .bind(before.unwrap_or(0))
                .bind(originals)
                .bind(filter.media)
                .bind(filter.quotes)
                .fetch_optional(&mut *connection(instance).await.ok()?)
                .await
                .ok()??;
        let actor = discovery::endpoint(&uri).ok()?;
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
        .load(cursor, before.unwrap_or(0), filter)
        .await
    })
    .await;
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
        discovery::read(
            &self.service.transport,
            url,
            Request::SignedGet {
                signer: self.signer.clone(),
            },
        )
        .await
        .ok()
    }

    async fn load(
        &self,
        mut cursor: Option<i64>,
        before: i64,
        filter: &StatusFilter,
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
                    || !public(activity)
                    || cursor.is_some_and(|before| n >= before)
                    || !event.ends_with("/activity")
                {
                    continue;
                }
                let note = &activity["object"];
                if activity["type"] == "Create"
                    && note["type"] == "Note"
                    && public(note)
                    && note["attributedTo"] == self.actor.as_str()
                    && note["inReplyTo"].is_null()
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
                if filter
                    .clone()
                    .batch(&rows, true)
                    .ok()?
                    .iter()
                    .any(|(_, v)| v.is_some())
                {
                    return Some(());
                }
            }
            let next = page_id(&collection, page["next"].as_str()?)??;
            if cursor.is_some_and(|n| next >= n)
                || items
                    .last()
                    .and_then(|v| remote_id(&self.actor, v["id"].as_str()?))
                    != Some(next)
            {
                return None;
            }
            cursor = Some(next);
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
        let (author, number) = uri.rsplit_once("/statuses/")?;
        status_id(number)?;
        let author = discovery::endpoint(author).ok()?;
        if author.domain() == Some(self.instance.domain.as_str())
            || author.port().is_some()
            || author.query().is_some()
        {
            return None;
        }
        match author.path().split('/').collect::<Vec<_>>().as_slice() {
            ["", "users", name] if !name.is_empty() => (),
            ["", "ap", "users", id] if status_id(id).is_some() => (),
            _ => return None,
        }
        let url = discovery::endpoint(&format!("{uri}/activity")).ok()?;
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
            || !note["inReplyTo"].is_null()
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
