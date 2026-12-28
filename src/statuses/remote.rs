//! Bounded public Mastodon lookups. The origin may report aggregate counts
//! and suggest reply URIs, but cannot speak for a third-party author.
use super::{Instance, Read, lookup, status_id};
use crate::{
    incoming::Service,
    outbound::{self, Request, discovery},
};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};
use url::Url;

// Mastodon's statuses index rejects requests for more than 20 IDs.
const INDEX_LIMIT: usize = 20;
const FIELDS: [&str; 4] = [
    "reblogs_count",
    "favourites_count",
    "quotes_count",
    "replies_count",
];
#[derive(Default)]
struct Metadata {
    counts: [Option<u32>; 4],
    card: Option<Card>,
    pending: Option<watch::Receiver<()>>,
}

struct Card {
    link: Url,
    image: Option<Url>,
    title: String,
    description: String,
    width: u64,
    height: u64,
}

impl Card {
    fn parse(row: &Value) -> Option<Self> {
        let c = &row["card"];
        if c["type"] != "link" || row["sensitive"] != false {
            return None;
        }
        let mut link = discovery::endpoint(c["url"].as_str()?).ok()?;
        if let Some(clean) = crate::tracking::card(link.as_str()) {
            link = discovery::endpoint(&clean).ok()?;
        }
        let image = match &c["image"] {
            Value::Null => None,
            image => Some(discovery::endpoint(image.as_str()?).ok()?),
        };
        let text = |key: &str, limit| {
            let raw = c[key].as_str().unwrap_or_default();
            (raw.len() <= limit && !raw.contains('\0')).then(|| raw.to_owned())
        };
        let size = |key: &str| c[key].as_u64().unwrap_or_default().min(16384);
        Some(Self {
            link,
            image,
            title: text("title", 512)?,
            description: text("description", 2048)?,
            width: size("width"),
            height: size("height"),
        })
    }

    fn matches(&self, p: &Value) -> bool {
        p.get("card").is_none()
            && p["sensitive"] == false
            && p["content"].as_str().is_some_and(|html| {
                html.replace("&amp;", "&")
                    .split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"'))
                    .any(|part| part == self.link.as_str())
            })
    }

    fn render(&self, local: &str, id: &str) -> Value {
        let image = self
            .image
            .as_ref()
            .map(|_| format!("https://{local}/api/v1/statuses/{id}/preview"));
        json!({"url":self.link.as_str(),"type":"link","title":self.title,"description":self.description,
            "image":image,
            "width":self.width,"height":self.height,"author_name":"","author_url":"",
            "provider_name":self.link.domain().unwrap_or_default(),"provider_url":"","html":"","embed_url":"","authors":[]})
    }
}

#[derive(Default)]
pub(crate) struct Cache {
    entries: Mutex<HashMap<String, (Instant, Metadata)>>,
}

enum Claim {
    New,
    Pending(watch::Receiver<()>),
    Skip,
}

impl Cache {
    // Limit both concurrent misses and retries after a timeout.
    fn claim(&self, key: String, pending: Option<&watch::Receiver<()>>) -> Claim {
        let Ok(mut entries) = self.entries.lock() else {
            return Claim::Skip;
        };
        let now = Instant::now();
        if let Some((expiry, meta)) = entries.get(&key)
            && *expiry > now
        {
            return match &meta.pending {
                Some(wait) if wait.has_changed().is_ok() => Claim::Pending(wait.clone()),
                _ => Claim::Skip,
            };
        }
        if entries.len() >= 4096 {
            entries.retain(|_, (expiry, _)| *expiry > now);
        }
        if entries.len() >= 4096 {
            return Claim::Skip;
        }
        let meta = Metadata {
            pending: pending.cloned(),
            ..Metadata::default()
        };
        entries.insert(key, (now + Duration::from_secs(30), meta));
        Claim::New
    }
}

fn origin<'a>(uri: &'a str, local: &str) -> Option<(Url, &'a str)> {
    let (actor, id) = uri.rsplit_once("/statuses/")?;
    let actor = discovery::endpoint(actor).ok()?;
    if actor.domain()? == local || actor.port().is_some() || actor.query().is_some() {
        return None;
    }
    match actor.path().split('/').collect::<Vec<_>>().as_slice() {
        ["", "users", name] if !name.is_empty() => (),
        ["", "ap", "users", id] if status_id(id).is_some() => (),
        _ => return None,
    }
    Some((actor, id))
}

fn public_status<'a>(post: &'a Value, local: &str) -> Option<(&'a str, Url, i64)> {
    let uri = post["uri"].as_str()?;
    let (actor, id) = origin(uri, local)?;
    let id = status_id(id)?;
    (post["visibility"] == "public" && post["account"]["uri"] == actor.as_str())
        .then_some((uri, actor, id))
}

async fn get(service: &Service, url: &Url) -> Option<Value> {
    loop {
        match service.transport.public_json(url, url).await {
            Err(outbound::Error::Busy) => sleep(Duration::from_millis(75)).await,
            result => return result.ok(),
        }
    }
}

async fn fetch_batch(service: &Service, instance: &Instance, host: &str, batch: &[(&str, i64)]) {
    let Ok(mut url) = Url::parse(&format!("{host}/api/v1/statuses")) else {
        return;
    };
    for (_, id) in batch {
        url.query_pairs_mut().append_pair("id[]", &id.to_string());
    }
    let Some(Value::Array(rows)) = get(service, &url).await else {
        return;
    };
    let mut authors = vec![];
    for row in rows.iter().take(INDEX_LIMIT) {
        let Some((uri, actor, id)) = public_status(row, &instance.domain) else {
            continue;
        };
        if row["id"].as_str().and_then(status_id) != Some(id) || !batch.contains(&(uri, id)) {
            continue;
        }
        authors.push((actor, &row["account"]));
        let counts = FIELDS.map(|key| {
            row[key]
                .as_u64()
                .and_then(|n| i32::try_from(n).ok())
                .map(|n| n as u32)
        });
        if let Ok(mut entries) = service.status_cache.entries.lock()
            && let Some(item) = entries.get_mut(uri)
        {
            *item = (
                Instant::now() + Duration::from_secs(120),
                Metadata {
                    counts,
                    card: Card::parse(row),
                    pending: item.1.pending.clone(),
                },
            );
        }
    }
    crate::profiles::seed(instance, host, authors.into_iter()).await;
}

#[derive(Clone, Copy)]
pub(super) enum Fetch {
    Cached,
    Links,
    All,
}

async fn fetch_metadata<'a>(
    service: &Service,
    instance: &Instance,
    posts: impl Iterator<Item = &'a Value>,
    fetch: Fetch,
) {
    if matches!(fetch, Fetch::Cached) {
        return;
    }
    let local = &instance.domain;
    let mut groups = HashMap::<String, Vec<(&str, i64)>>::new();
    let (done, pending) = watch::channel(());
    let mut waits = vec![];
    for post in posts.flat_map(|p| [p, &p["reblog"]]) {
        if matches!(fetch, Fetch::Links)
            && (post.get("card").is_some()
                || post["sensitive"] != false
                || !post["content"]
                    .as_str()
                    .is_some_and(|s| s.contains("https://")))
        {
            continue;
        }
        let Some((uri, actor, id)) = public_status(post, local) else {
            continue;
        };
        let host = actor.origin().ascii_serialization();
        if (groups.len() >= 4 && !groups.contains_key(&host))
            || groups.get(&host).is_some_and(|batch| batch.len() >= 40)
        {
            continue;
        }
        match service.status_cache.claim(uri.into(), Some(&pending)) {
            Claim::New => groups.entry(host).or_default().push((uri, id)),
            Claim::Pending(wait) if !wait.same_channel(&pending) => waits.push(wait),
            _ => {}
        }
    }
    let _ = timeout(Duration::from_millis(1200), async {
        stream::iter(groups)
            .for_each_concurrent(4, |(host, batch)| async move {
                for chunk in batch.chunks(INDEX_LIMIT) {
                    fetch_batch(service, instance, &host, chunk).await;
                }
            })
            .await;
        // A phone can open the same status from another timeline while
        // its metadata is loading. Signal our work before waiting for others.
        // Cancellation also drops the sender and releases all waiters.
        drop(done);
        for mut wait in waits {
            let _ = wait.changed().await;
        }
    })
    .await;
}

pub(super) async fn enrich(
    service: &Service,
    instance: &Instance,
    posts: &mut [Value],
    fetch: Fetch,
) {
    fetch_metadata(service, instance, posts.iter(), fetch).await;
    // The client may open the profile directly from this embedded account.
    // Re-read sanitized cards after the batch, including boosted originals.
    if !matches!(fetch, Fetch::Cached)
        && posts.iter().flat_map(|p| [p, &p["reblog"]]).any(|p| {
            p["account"]["followers_count"].is_null()
                && public_status(p, &instance.domain).is_some()
        })
    {
        super::decorate_authors(instance, posts).await;
    }
    apply_cached(service, &instance.domain, posts.iter_mut(), true);
}

pub(super) async fn enrich_context(
    service: &Service,
    instance: &Instance,
    context: &mut Value,
    fetch: Fetch,
) {
    let Some(context) = context.as_object_mut() else {
        return;
    };
    // Ancestors and descendants share the same request budget.
    let posts = context.values().filter_map(Value::as_array).flatten();
    fetch_metadata(service, instance, posts, fetch).await;
    let posts = context
        .values_mut()
        .filter_map(Value::as_array_mut)
        .flatten();
    apply_cached(service, &instance.domain, posts, false);
}

fn apply_cached<'a>(
    service: &Service,
    local: &str,
    posts: impl Iterator<Item = &'a mut Value>,
    include_counts: bool,
) {
    let Ok(entries) = service.status_cache.entries.lock() else {
        return;
    };
    for post in posts {
        for path in ["", "/reblog"] {
            let Some(p) = post.pointer_mut(path) else {
                continue;
            };
            let Some((uri, _, _)) = public_status(p, local) else {
                continue;
            };
            let Some((expiry, meta)) = entries.get(uri) else {
                continue;
            };
            if *expiry <= Instant::now() {
                continue;
            }
            if let Some(card) = &meta.card
                && (card.image.is_none() || cfg!(all(target_os = "linux", target_arch = "x86_64")))
                && card.matches(p)
                && let Some(id) = p["id"].as_str()
            {
                p["card"] = card.render(local, id);
            }
            if include_counts {
                // Local and remote sets overlap. Do not sum them.
                for (key, n) in FIELDS.iter().zip(&meta.counts) {
                    if let Some(n) = n
                        && u64::from(*n) > p[*key].as_u64().unwrap_or_default()
                    {
                        p[*key] = json!(n);
                    }
                }
            }
        }
    }
}

// A Mastodon context uses numeric IDs even for replies hosted elsewhere.
// GoToSocial exposes the Note itself under a canonical 26-character ULID.
fn is_ulid(id: &str) -> bool {
    id.len() == 26
        && id.as_bytes()[0] <= b'7'
        && id
            .bytes()
            .all(|b| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&b))
}

struct Reply<'a> {
    author: Option<Url>,
    url: Url,
    src: &'a str,
    parent: &'a str,
}

impl<'a> Reply<'a> {
    fn new(src: &'a str, parent: &'a str, local: &str) -> Option<Self> {
        let note = discovery::endpoint(src).ok()?;
        if note.domain()? == local || note.port().is_some() || note.query().is_some() {
            return None;
        }
        let (author, url) = match origin(src, local) {
            Some((actor, id)) if status_id(id).is_some() => (
                Some(actor),
                discovery::endpoint(&format!("{src}/activity")).ok()?,
            ),
            Some((actor, id)) if is_ulid(id) => (Some(actor), note),
            _ => {
                // Misskey's Note URI names the post independently of the actor.
                let id = note.path().strip_prefix("/notes/")?;
                if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
                    return None;
                }
                (None, note)
            }
        };
        Some(Self {
            author,
            url,
            src,
            parent,
        })
    }
}

fn readable_reply(row: &Value) -> bool {
    matches!(row["visibility"].as_str(), Some("public" | "unlisted"))
}

pub(super) async fn replies(
    instance: &Instance,
    service: &Service,
    id: i64,
    token: &[u8; 32],
) -> Option<()> {
    let root = lookup(instance, id, Some(*token), Read::Status)
        .await
        .ok()??;
    let (uri, actor, number) = public_status(&root, &instance.domain)?;
    let url = actor
        .join(&format!("/api/v1/statuses/{number}/context"))
        .ok()?;
    if !matches!(
        service.status_cache.claim(format!("thread:{uri}"), None),
        Claim::New
    ) {
        return None;
    }
    let context = get(service, &url).await?;
    let children = context["descendants"].as_array()?;
    if children.is_empty() {
        return Some(());
    }
    let signer = service
        .load_signer(&format!("https://{}/actor", instance.domain))
        .await
        .ok()?;
    // The IDs in the context belong to the root server. Only a verified
    // parent is allowed to anchor another level of the thread.
    let mut parents = HashMap::from([(number, uri)]);
    let existing = lookup(instance, id, Some(*token), Read::Context)
        .await
        .ok()??;
    // Previously imported replies may predate the first profile lookup.
    // Ignore foreign account data repeated by the thread's host.
    if let Some(known) = existing["descendants"].as_array() {
        crate::profiles::seed(
            instance,
            &actor.origin().ascii_serialization(),
            children.iter().take(64).filter_map(|row| {
                let (uri, author, _) = public_status(row, &instance.domain)?;
                known
                    .iter()
                    .any(|r| r["uri"] == uri && r["account"]["uri"] == author.as_str())
                    .then_some((author, &row["account"]))
            }),
        )
        .await;
    }
    let mut attempts = 0;
    let mut authors = HashMap::new();
    for child in children.iter().take(64) {
        if !readable_reply(child) {
            continue;
        }
        let Some(parent) = child["in_reply_to_id"]
            .as_str()
            .and_then(status_id)
            .and_then(|n| parents.get(&n))
            .copied()
        else {
            continue;
        };
        let Some(key) = child["id"].as_str().and_then(status_id) else {
            continue;
        };
        let Some(src) = child["uri"].as_str() else {
            continue;
        };
        if parents.contains_key(&key) || src == uri {
            continue;
        }
        if existing["descendants"]
            .as_array()?
            .iter()
            .any(|row| row["uri"] == src && readable_reply(row))
        {
            parents.insert(key, src);
            continue;
        }
        let Some(reply) = Reply::new(src, parent, &instance.domain) else {
            continue;
        };
        attempts += 1;
        if attempts > 16 {
            break;
        }
        if timeout(
            Duration::from_secs(3),
            import(instance, service, token, &signer, reply, &mut authors),
        )
        .await
        .is_ok_and(|r| r.is_some())
        {
            parents.insert(key, src);
        }
    }
    // An unavailable profile should leave time for the rest of the thread.
    stream::iter(authors)
        .for_each_concurrent(4, |(author, (id, handle))| async move {
            crate::profiles::refresh(
                instance,
                service,
                &json!({"id":id.to_string(),"acct":handle,"uri":author.as_str()}),
            )
            .await;
        })
        .await;
    Some(())
}

async fn import(
    instance: &Instance,
    service: &Service,
    token: &[u8; 32],
    signer: &crate::actors::Signer,
    Reply {
        author,
        url,
        src,
        parent,
    }: Reply<'_>,
    authors: &mut HashMap<Url, (i64, String)>,
) -> Option<()> {
    let mut fetched: Value = discovery::read(
        &service.transport,
        &url,
        Request::SignedGet {
            signer: signer.clone(),
        },
    )
    .await
    .ok()?;
    crate::addresses::identify(&mut fetched, &instance.domain);
    let (author, create) = if src == url.as_str() {
        let named = discovery::endpoint(fetched["attributedTo"].as_str()?).ok()?;
        if named.origin() != url.origin() || author.is_some_and(|expected| expected != named) {
            return None;
        }
        // Use an internal envelope for the existing Note importer. Copy
        // addressing only from the author's Note, never from context hints.
        let mut envelope = json!({"type":"Create","id":format!("{src}#fedis-thread"),
            "actor":named.as_str()});
        for key in ["to", "cc"] {
            if let Some(value) = fetched.get(key) {
                envelope[key] = value.clone();
            }
        }
        envelope["object"] = fetched;
        (named, envelope)
    } else {
        let author = author?;
        if fetched["id"] != url.as_str()
            || fetched["actor"] != author.as_str()
            || fetched["type"] != "Create"
        {
            return None;
        }
        (author, fetched)
    };
    let note = &create["object"];
    if note["type"] != "Note"
        || note["id"] != src
        || note["attributedTo"] != author.as_str()
        || note["inReplyTo"] != parent
        || !crate::profiles::public_or_unlisted(&create)
        || !crate::profiles::public_or_unlisted(note)
    {
        return None;
    }
    let (id, new_handle) = if let Some((id, _)) = authors.get(&author) {
        (*id, None)
    } else {
        let (id, handle) = discovery::boost_author(
            &instance.pool,
            &service.transport,
            &instance.domain,
            &author,
            signer,
        )
        .await
        .ok()?;
        (id, Some(handle))
    };
    sqlx::query_scalar::<_, Option<i64>>("SELECT fedis.thread_create($1,$2,$3,$4)")
        .bind(id)
        .bind(token.as_slice())
        .bind(author.as_str())
        .bind(create.to_string())
        .fetch_one(&mut *crate::profiles::connection(instance).await.ok()?)
        .await
        .ok()??;
    if let Some(handle) = new_handle {
        authors.insert(author, (id, handle));
    }
    Some(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(crate) async fn preview(
    axum::extract::State(instance): axum::extract::State<Instance>,
    axum::Extension(service): axum::Extension<Option<std::sync::Arc<Service>>>,
    axum::Extension(uploads): axum::Extension<crate::uploads::Service>,
    axum::extract::Path(raw): axum::extract::Path<String>,
    headers: axum::http::HeaderMap,
) -> Result<axum::response::Response, axum::response::Response> {
    let missing = || super::error(axum::http::StatusCode::NOT_FOUND);
    let id = status_id(&raw).ok_or_else(missing)?;
    let service = service.ok_or_else(missing)?;
    let digest = if headers.contains_key(axum::http::header::AUTHORIZATION) {
        Some(
            crate::verification::profile(&instance, headers.clone(), &["read", "read:statuses"])
                .await?
                .digest,
        )
    } else {
        None
    };
    let source = || async {
        let post = lookup(&instance, id, digest, Read::Status).await.ok()??;
        let (uri, actor, _) = public_status(&post, &instance.domain)?;
        let entries = service.status_cache.entries.lock().ok()?;
        let (expiry, meta) = entries.get(uri)?;
        let card = meta.card.as_ref()?;
        (*expiry > Instant::now() && card.matches(&post)).then(|| (actor, card.image.clone()))
    };
    // Mobile clients can keep a status longer than our in-memory cache.
    let (actor, image) = if let Some(pair) = source().await {
        pair
    } else {
        let mut post = lookup(&instance, id, digest, Read::Status)
            .await
            .ok()
            .flatten()
            .ok_or_else(missing)?;
        if post.get("card").is_some()
            || post["sensitive"] != false
            || public_status(&post, &instance.domain).is_none()
        {
            return Err(missing());
        }
        enrich(
            &service,
            &instance,
            std::slice::from_mut(&mut post),
            Fetch::All,
        )
        .await;
        source().await.ok_or_else(missing)?
    };
    let image = image.ok_or_else(missing)?;
    let result =
        crate::uploads::files::picture(&instance, &service, &uploads, &headers, &actor, &image)
            .await
            .map_err(super::error)?;
    if source().await != Some((actor.clone(), Some(image.clone()))) {
        return Err(missing());
    }
    service
        .transport
        .check(&actor, &image, crate::domain_policy::Operation::Media)
        .await
        .map_err(|_| missing())?;
    Ok(result)
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
pub(crate) async fn preview() -> axum::response::Response {
    super::error(axum::http::StatusCode::NOT_FOUND)
}
