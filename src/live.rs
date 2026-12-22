//! One pull reader per streaming process. Log entries are routing candidates.
//! Always authorize recipients before disclosing even an ID.
use sqlx::{PgPool, Row, postgres::PgListener};
use tokio::{
    sync::mpsc,
    task::JoinSet,
    time::{Duration, sleep},
};

const POLL: Duration = Duration::from_secs(1);

#[derive(Debug, PartialEq)]
pub struct Change {
    /// Post ID, notification ID or completed decision cutoff, by event.
    pub target: i64,
    pub recipient_id: Option<i64>,
    pub version: i64,
    pub event: String,
    pub previous_audience: Option<String>,
    pub previous_recipients: Option<Vec<i64>>,
}

#[derive(Debug, PartialEq)]
pub enum Update {
    Batch(Vec<Change>),
    /// Close all local streams and require a REST refresh before continuing.
    ReconnectAndResync,
}

pub struct Reader {
    pool: PgPool,
    domain: String,
    position: i64,
    wake: mpsc::Receiver<()>,
    // Dropping the reader also stops the dedicated listener.
    _listener: JoinSet<()>,
}

async fn listen(pool: &PgPool) -> Result<PgListener, sqlx::Error> {
    let mut listener = PgListener::connect_with(pool).await?;
    listener.listen("fedis_live").await?;
    Ok(listener)
}

// Keep draining notifications even when routing is slow. Reconnection cannot
// block timer reads, and at most one wakeup needs to be remembered.
async fn signals(pool: PgPool, mut listener: PgListener, wake: mpsc::Sender<()>) {
    loop {
        if listener.try_recv().await.is_err() {
            drop(listener);
            loop {
                if pool.is_closed() {
                    return;
                }
                sleep(POLL).await;
                if let Ok(new) = listen(&pool).await {
                    listener = new;
                    break;
                }
            }
        }
        let _ = wake.try_send(());
    }
}

impl Reader {
    /// Start before accepting subscribers. Reserve one pool slot for LISTEN
    /// and at least one other for catch-up queries.
    pub async fn start(pool: PgPool, domain: String) -> Result<Self, sqlx::Error> {
        if pool.options().get_max_connections() < 2 {
            return Err(sqlx::Error::Protocol(
                "live reader needs two connections".into(),
            ));
        }
        let listener = listen(&pool).await?;
        let (sender, wake) = mpsc::channel(1);
        let mut reader = Self {
            pool,
            domain,
            position: 0,
            wake,
            _listener: JoinSet::new(),
        };
        reader.position = reader.read(None).await?.0;
        reader
            ._listener
            .spawn(signals(reader.pool.clone(), listener, sender));
        Ok(reader)
    }

    async fn read(
        &self,
        position: Option<i64>,
    ) -> Result<(i64, Vec<sqlx::postgres::PgRow>), sqlx::Error> {
        let mut conn = self.pool.acquire().await?;
        crate::database::check_session(&mut conn, &self.domain)
            .await
            .map_err(|e| sqlx::Error::Protocol(e.into()))?;
        let rows = sqlx::query("SELECT * FROM fedis.read_live_batch($1) ORDER BY change_id")
            .bind(position)
            .fetch_all(&mut *conn)
            .await?;
        let head = rows
            .first()
            .ok_or(sqlx::Error::RowNotFound)?
            .try_get("head")?;
        Ok((head, rows))
    }

    /// Retry errors on this same reader to preserve the cursor. If replacing
    /// it, disconnect subscribers first since a new reader starts at the head.
    pub async fn next(&mut self) -> Result<Update, sqlx::Error> {
        loop {
            let (head, rows) = self.read(Some(self.position)).await?;
            if self.position != head {
                if rows[0].try_get::<Option<i64>, _>("target")?.is_none() {
                    self.position = head;
                    return Ok(Update::ReconnectAndResync);
                }
                let mut changes = Vec::with_capacity(rows.len());
                for row in rows {
                    changes.push(Change {
                        recipient_id: row.try_get("recipient_id")?,
                        target: row.try_get("target")?,
                        version: row.try_get("version")?,
                        event: row.try_get("event")?,
                        previous_audience: row.try_get("previous_audience")?,
                        previous_recipients: row.try_get("previous_recipients")?,
                    });
                }
                self.position += 1;
                return Ok(Update::Batch(changes));
            }
            tokio::select! {
                _ = sleep(POLL) => (),
                _ = crate::jobs::LIVE_READY.notified() => (),
                signal = self.wake.recv() => if signal.is_none() {
                    return Err(sqlx::Error::PoolClosed);
                },
            }
        }
    }
}

mod routing;
pub(crate) mod transport;
pub use routing::{Channel, Connection, Delivery, Router, Writer};
