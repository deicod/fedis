use sqlx::{Connection, PgPool, Postgres, Transaction};

/// Schedule work once while pending. The caller commits the work record and
/// job together, or rolls back both on any error.
#[allow(dead_code)] // M4-09 will enqueue during publication.
pub(crate) async fn enqueue(
    tx: &mut Transaction<'_, Postgres>,
    kind: &str,
    work_id: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT fedis.enqueue($1, $2)")
        .bind(kind)
        .bind(work_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub(crate) struct Lease {
    id: i64,
    pub work_id: i64,
    generation: i64,
}

/// Claim up to 64 free slots in one autocommitted statement.
pub(crate) async fn claim(
    pool: &PgPool,
    domain: &str,
    kind: &str,
    slots: usize,
) -> Result<Vec<Lease>, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    crate::database::check_session(&mut conn, domain)
        .await
        .map_err(|e| sqlx::Error::Protocol(e.into()))?;
    let rows: Vec<(i64, i64, i64)> = sqlx::query_as("SELECT * FROM fedis.claim_jobs($1,$2)")
        .bind(kind)
        .bind(i32::try_from(slots).unwrap_or(i32::MAX))
        .fetch_all(&mut *conn)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(id, work_id, generation)| Lease {
            id,
            work_id,
            generation,
        })
        .collect())
}

impl Lease {
    #[allow(dead_code)] // Reserved for long handlers.
    pub async fn renew(&self, pool: &PgPool) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar("SELECT fedis.renew_job($1,$2)")
            .bind(self.id)
            .bind(self.generation)
            .fetch_one(pool)
            .await
    }

    /// Apply only short local writes here, after external work has finished.
    /// Return None from apply for completion or Some(seconds) for retry.
    /// A false result means ownership was lost and no writes committed.
    pub async fn finish(
        &self,
        pool: &PgPool,
        domain: &str,
        apply: impl AsyncFnOnce(&mut Transaction<'_, Postgres>) -> Result<Option<u16>, sqlx::Error>,
    ) -> Result<bool, sqlx::Error> {
        let mut conn = pool.acquire().await?;
        crate::database::check_session(&mut conn, domain)
            .await
            .map_err(|e| sqlx::Error::Protocol(e.into()))?;
        let mut tx = conn.begin().await?;
        let owned: bool = sqlx::query_scalar("SELECT fedis.lock_job($1,$2)")
            .bind(self.id)
            .bind(self.generation)
            .fetch_one(&mut *tx)
            .await?;
        if !owned {
            tx.rollback().await?;
            return Ok(false);
        }
        let delay = apply(&mut tx).await?;
        let finished: bool = sqlx::query_scalar("SELECT fedis.finish_job($1,$2,$3)")
            .bind(self.id)
            .bind(self.generation)
            .bind(delay.map(i32::from))
            .fetch_one(&mut *tx)
            .await?;
        if finished {
            tx.commit().await?;
        } else {
            tx.rollback().await?;
        }
        Ok(finished)
    }
}

#[cfg(all(test, unix))]
mod tests;

use std::time::Duration;
use tokio::{sync::watch, task::JoinSet};

const SLOTS: usize = 4;

/// Run the synthetic no-op queue until shutdown. No feature jobs are supported yet.
pub async fn run_worker(
    pool: PgPool,
    domain: String,
    shutdown: watch::Receiver<bool>,
) -> Result<(), &'static str> {
    run_test_queue(pool, domain, shutdown, |_| async {}).await
}

async fn run_test_queue<F: Future<Output = ()> + Send + 'static>(
    pool: PgPool,
    domain: String,
    mut shutdown: watch::Receiver<bool>,
    handle: impl Fn(i64) -> F,
) -> Result<(), &'static str> {
    let mut active = JoinSet::new();
    let mut delay = 100u64;
    while !*shutdown.borrow() && shutdown.has_changed().is_ok() {
        while let Some(result) = active.try_join_next() {
            result.map_err(|_| "worker task failed")?;
        }
        // Only this loop starts handlers. Keep the free slots reserved while
        // the claim commits, including if shutdown arrives during the query.
        let free = SLOTS - active.len();
        if free == 0 {
            active
                .join_next()
                .await
                .unwrap()
                .map_err(|_| "worker task failed")?;
            continue;
        }
        match claim(&pool, &domain, "worker_test", free).await {
            Ok(jobs) if !jobs.is_empty() => {
                delay = 100;
                for job in jobs {
                    let pool = pool.clone();
                    let domain = domain.clone();
                    let work = handle(job.work_id);
                    active.spawn(async move {
                        work.await;
                        if job
                            .finish(&pool, &domain, async |_| Ok(None))
                            .await
                            .is_err()
                        {
                            eprintln!("job completion failed");
                        }
                    });
                }
                continue;
            }
            Err(_) => eprintln!("job claim failed"),
            _ => {}
        }
        let jitter = getrandom::u32().unwrap_or_default() as u64 % delay;
        tokio::select! {
            _ = shutdown.changed() => break,
            _ = tokio::time::sleep(Duration::from_millis(delay + jitter)) => {}
        }
        delay = (delay * 2).min(1000);
    }
    while let Some(result) = active.join_next().await {
        result.map_err(|_| "worker task failed")?;
    }
    Ok(())
}
