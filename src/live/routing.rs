use super::{POLL, Update};
use sqlx::{Error, PgPool, Row};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch},
    time::timeout,
};

type Grant = [u8; 32];
type Channels = HashMap<Channel, u64>;
const QUEUE: usize = 32;
const MAX_CHANNELS: usize = 16;
pub(super) const WAIT: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Channel {
    Home,
    Notifications,
    List(i64),
}
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Connection(u64);

#[derive(Clone, Copy)]
struct Ticket {
    channel: Channel,
    generation: u64,
    target: i64,
    revision: i64,
    event: &'static str,
}

impl Ticket {
    fn alert(self) -> bool {
        matches!(self.event, "notification" | "notifications_merged")
    }

    fn removal(self) -> bool {
        self.event == "delete"
    }

    /// The IDs that the reader may learn according to this answer
    fn allowed(self, row: &sqlx::postgres::PgRow) -> Vec<i64> {
        if self.removal() {
            row.get("ids")
        } else if row.get("eligible") {
            vec![self.target]
        } else {
            vec![]
        }
    }
}

pub struct Delivery {
    pub channel: Channel,
    pub event: &'static str,
    pub payload: String,
}

struct Client {
    grant: Grant,
    member: i64,
    viewer: i64,
    alerts: bool,
    channels: watch::Sender<Channels>,
    queue: mpsc::Sender<Ticket>,
}

#[derive(Default)]
struct Registry {
    clients: HashMap<Connection, Client>,
    grants: HashMap<Grant, HashSet<Connection>>,
    members: HashMap<i64, HashSet<Connection>>,
}
impl Registry {
    fn close(&mut self, id: Connection) {
        if let Some(client) = self.clients.remove(&id) {
            remove(&mut self.grants, client.grant, id);
            remove(&mut self.members, client.member, id);
        }
    }
}
fn remove<K: Eq + std::hash::Hash>(
    index: &mut HashMap<K, HashSet<Connection>>,
    key: K,
    id: Connection,
) {
    if let Some(set) = index.get_mut(&key) {
        set.remove(&id);
        if set.is_empty() {
            index.remove(&key);
        }
    }
}

#[derive(Clone)]
struct Store {
    pool: PgPool,
    domain: String,
}
impl Store {
    async fn identity(&self, grant: Grant) -> Result<(i64, i64, bool), Error> {
        timeout(WAIT, async {
            let mut conn = self.pool.acquire().await?;
            crate::database::check_session(&mut conn, &self.domain)
                .await
                .map_err(|e| Error::Protocol(e.into()))?;
            sqlx::query_as("SELECT member,viewer,alerts FROM fedis.live_identity($1)")
                .bind(grant.as_slice())
                .fetch_one(&mut *conn)
                .await
        })
        .await
        .map_err(|_| Error::PoolTimedOut)?
    }

    async fn view(
        &self,
        grant: Grant,
        channel: Channel,
        ticket: Option<Ticket>,
        delivering: bool,
    ) -> Result<sqlx::postgres::PgRow, Error> {
        timeout(WAIT, async {
            let mut conn = self.pool.acquire().await?;
            crate::database::check_session(&mut conn, &self.domain)
                .await
                .map_err(|e| Error::Protocol(e.into()))?;
            if channel == Channel::Notifications || ticket.is_some_and(Ticket::alert) {
                // Use the same snapshot for verification and rendering as REST.
                let mut tx = sqlx::Connection::begin(&mut *conn).await?;
                let snapshot = if delivering {
                    "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ"
                } else {
                    "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY"
                };
                sqlx::query(snapshot).execute(&mut *tx).await?;
                let row = sqlx::query(
                    "SELECT payload, payload IS NOT NULL AS eligible
                     FROM fedis.live_alert($1,$2,$3,$4)",
                )
                .bind(grant.as_slice())
                .bind(channel == Channel::Home)
                .bind(ticket.map(|t| t.target))
                .bind(ticket.is_some_and(|t| t.event == "notifications_merged"))
                .fetch_one(&mut *tx)
                .await?;
                tx.commit().await?;
                return Ok(row);
            }
            // Both functions return no row once the access has ended.
            sqlx::query(if ticket.is_some_and(Ticket::removal) {
                "SELECT ids, ids<>'{}' AS eligible FROM fedis.live_removals($1,$2,$3,$4)"
            } else {
                "SELECT *, author IS NOT NULL AS eligible FROM fedis.live_view($1,$2,$3,$4)"
            })
            .bind(grant.as_slice())
            .bind(match channel {
                Channel::Home | Channel::Notifications => None,
                Channel::List(id) => Some(id),
            })
            .bind(ticket.map(|t| t.target))
            .bind(ticket.map(|t| t.revision))
            .fetch_one(&mut *conn)
            .await
        })
        .await
        .map_err(|_| Error::PoolTimedOut)?
    }
}

pub struct Router {
    store: Store,
    registry: Arc<Mutex<Registry>>,
    sequence: std::sync::atomic::AtomicU64,
}

pub struct Writer {
    id: Connection,
    registry: std::sync::Weak<Mutex<Registry>>,
    store: Store,
    grant: Grant,
    channels: watch::Receiver<Channels>,
    queue: mpsc::Receiver<Ticket>,
}
impl Drop for Writer {
    fn drop(&mut self) {
        if let Some(registry) = self.registry.upgrade() {
            registry.lock().unwrap().close(self.id);
        }
    }
}

impl Router {
    pub fn new(pool: PgPool, domain: String) -> Self {
        Self {
            store: Store { pool, domain },
            registry: Default::default(),
            sequence: Default::default(),
        }
    }

    pub async fn connect(&self, grant: Grant) -> Result<(Connection, Writer), Error> {
        let (member, viewer, alerts) = self.store.identity(grant).await?;
        let sequence = self
            .sequence
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let id = Connection(sequence);
        let (queue, rx) = mpsc::channel(QUEUE);
        let (channels, subscriptions) = watch::channel(Channels::new());
        let mut registry = self.registry.lock().unwrap();
        registry.clients.insert(
            id,
            Client {
                grant,
                member,
                viewer,
                alerts,
                channels,
                queue,
            },
        );
        registry.members.entry(member).or_default().insert(id);
        registry.grants.entry(grant).or_default().insert(id);
        Ok((
            id,
            Writer {
                id,
                registry: Arc::downgrade(&self.registry),
                store: self.store.clone(),
                grant,
                channels: subscriptions,
                queue: rx,
            },
        ))
    }

    pub async fn subscribe(&self, id: Connection, channel: Channel) -> Result<(), Error> {
        let grant = self
            .registry
            .lock()
            .unwrap()
            .clients
            .get(&id)
            .ok_or(Error::RowNotFound)?
            .grant;
        self.store.view(grant, channel, None, false).await?;
        let registry = self.registry.lock().unwrap();
        let client = registry.clients.get(&id).ok_or(Error::RowNotFound)?;
        if client.channels.borrow().contains_key(&channel) {
            return Ok(());
        }
        if client.channels.borrow().len() >= MAX_CHANNELS {
            return Err(Error::Protocol("subscription limit".into()));
        }
        let sequence = self
            .sequence
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        client.channels.send_modify(|map| {
            map.insert(channel, sequence);
        });
        Ok(())
    }

    pub fn unsubscribe(&self, id: Connection, channel: Channel) {
        if let Some(client) = self.registry.lock().unwrap().clients.get(&id) {
            client.channels.send_modify(|map| {
                map.remove(&channel);
            });
        }
    }

    pub fn revoke_grant(&mut self, grant: Grant) {
        let mut registry = self.registry.lock().unwrap();
        for id in registry.grants.remove(&grant).unwrap_or_default() {
            registry.close(id);
        }
    }
    pub fn revoke_membership(&mut self, member: i64) {
        let mut registry = self.registry.lock().unwrap();
        for id in registry.members.remove(&member).unwrap_or_default() {
            registry.close(id);
        }
    }

    /// Serialize batches from one Reader. Never await a socket or queue slot.
    pub async fn route(&self, update: Update) {
        let Update::Batch(changes) = update else {
            *self.registry.lock().unwrap() = Registry::default();
            return;
        };
        let mut groups = HashMap::new();
        for (&id, client) in &self.registry.lock().unwrap().clients {
            for (&channel, &generation) in client.channels.borrow().iter() {
                groups
                    .entry((
                        client.grant,
                        channel,
                        client.viewer,
                        client.alerts,
                        client.member,
                    ))
                    .or_insert_with(Vec::new)
                    .push((id, generation));
            }
        }
        for change in changes {
            let event = match change.event.as_str() {
                "create" => "update",
                "edit" => "status.update",
                "delete" => "delete",
                "notification" => "notification",
                "notifications_merged" => "notifications_merged",
                _ => continue,
            };
            for (&(grant, channel, viewer, alerts, member), clients) in &groups {
                if change.staff_member_id.is_some_and(|staff| staff != member) {
                    continue;
                }
                match change.recipient_id {
                    Some(account)
                        if !alerts || viewer != account || matches!(channel, Channel::List(_)) =>
                    {
                        continue;
                    }
                    None if channel == Channel::Notifications => continue,
                    _ => (),
                }
                let mut ticket = Ticket {
                    channel,
                    generation: 0,
                    target: change.target,
                    revision: change.version,
                    event,
                };
                let eligible = self
                    .store
                    .view(grant, channel, Some(ticket), false)
                    .await
                    .and_then(|row| row.try_get::<bool, _>("eligible"));
                if matches!(eligible, Ok(false)) {
                    continue;
                }
                let mut registry = self.registry.lock().unwrap();
                for &(id, generation) in clients {
                    ticket.generation = generation;
                    let Some(client) = registry.clients.get(&id) else {
                        continue;
                    };
                    if eligible.is_err() || client.queue.try_send(ticket).is_err() {
                        registry.close(id);
                    }
                }
            }
        }
    }
}

impl Writer {
    fn active(&self, t: Ticket) -> bool {
        self.channels.borrow().get(&t.channel) == Some(&t.generation)
    }

    /// One task per transport. A canceled write must discard the transport.
    pub async fn run(mut self, mut send: impl AsyncFnMut(Delivery) -> Result<(), ()>) {
        let mut poll = tokio::time::interval_at(tokio::time::Instant::now() + POLL, POLL);
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let t = tokio::select! {
                biased;
                result = self.channels.changed() => {
                    if result.is_err() { return }
                    continue
                }
                _ = poll.tick() => {
                    if self.store.identity(self.grant).await.is_err() { return }
                    continue
                }
                item = self.queue.recv() => match item {
                    Some(t) => t,
                    None => return,
                },
            };
            if !self.active(t) {
                continue;
            }
            let Ok(row) = self.store.view(self.grant, t.channel, Some(t), true).await else {
                return;
            };
            if !self.active(t) || !row.get::<bool, _>("eligible") {
                continue;
            }
            // A deleted post can take boosts with it, each with its own event
            // and its own right to be announced.
            let mut allowed = t.allowed(&row);
            let payloads = if t.removal() {
                allowed.iter().map(ToString::to_string).collect()
            } else if t.alert() {
                let Ok(alert) = crate::tracking::notification(row.get("payload")) else {
                    return;
                };
                vec![alert]
            } else {
                let Ok(Some(status)) = crate::statuses::render(&row, true, false) else {
                    return;
                };
                vec![status.to_string()]
            };
            if payloads.iter().any(|p| p.len() > 256 * 1024) || self.channels.has_changed().is_err()
            {
                return;
            }
            for (id, payload) in allowed.clone().into_iter().zip(payloads) {
                if !allowed.contains(&id) {
                    continue;
                }
                let write = send(Delivery {
                    channel: t.channel,
                    event: t.event,
                    payload,
                });
                tokio::pin!(write);
                // Keep the deadline running through permission checks. Never
                // resume a blocked transport after a failed authorization.
                let writing = async {
                    loop {
                        tokio::select! {
                            biased;
                            result = self.channels.changed() => {
                                if result.is_err() || !self.active(t) { return Err(()) }
                            }
                            _ = poll.tick() => {
                                let row = self.store.view(self.grant, t.channel, Some(t), false)
                                    .await.map_err(|_| ())?;
                                allowed = t.allowed(&row);
                                if !allowed.contains(&id) { return Err(()) }
                            }
                            result = &mut write => return result,
                        }
                    }
                };
                if !matches!(timeout(WAIT, writing).await, Ok(Ok(()))) {
                    return;
                }
            }
        }
    }
}
