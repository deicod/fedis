mod inbox;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod media;
use sqlx::{Connection, PgPool, Postgres, Transaction};

/// Schedule work once while pending. The caller commits the work record and
/// job together, or rolls back both on any error.
#[cfg(test)]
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
    pub(crate) id: i64,
    pub work_id: i64,
    pub(crate) generation: i64,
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

pub(crate) async fn process_batch(
    kind: &str,
    job: &Lease,
    tx: &mut Transaction<'_, Postgres>,
) -> Result<Option<u16>, sqlx::Error> {
    let more: bool = sqlx::query_scalar(match kind {
        "notifications" | "mention" | "quote" | "remote_alert" | "favourite" | "follow"
        | "follow_request" => "SELECT fedis.notification_batch($1,$2)",
        "notification_decision" => "SELECT fedis.apply_notification_decision($1,$2)",
        "moderation_warning" => "SELECT fedis.warn_owners($1,$2)",
        "admin.report" | "admin.sign_up" => "SELECT fedis.staff_alert_batch($1,$2)",
        "incoming_response" => "SELECT fedis.apply_incoming_response($1,$2)",
        "incoming_note" => "SELECT fedis.apply_incoming_note($1,$2)",
        "expand" => "SELECT fedis.expand_create($1,$2)",
        "poll_close" => "SELECT fedis.close_poll($1,$2)",
        "quote_revoke" => "SELECT fedis.expand_quote_revoke($1,$2)",
        "actor_update" => "SELECT fedis.expand_actor_update($1,$2)",
        "domain_cleanup" => "SELECT fedis.cleanup_domain($1,$2)",
        "search" => "SELECT fedis.search_batch($1,$2)",
        "links" => "SELECT fedis.link_batch($1,$2)",
        "home" => "SELECT fedis.prepare_home($1,$2)",
        _ => return Ok(None),
    })
    .bind(job.id)
    .bind(job.generation)
    .fetch_one(&mut **tx)
    .await?;
    Ok(more.then_some(0))
}

/// Leave delivery jobs pending unless this process can sign them.
pub async fn run_worker(
    pool: PgPool,
    domain: String,
    shutdown: watch::Receiver<bool>,
) -> Result<(), &'static str> {
    if let Some(key) = crate::incoming::wrapping_key().map_err(|_| "invalid actor key")? {
        run_federation_worker(
            pool,
            domain,
            shutdown,
            crate::outbound::Transport::new(Default::default()),
            key,
        )
        .await
    } else {
        run_queues(pool, domain, shutdown, SLOTS, None, |_| async {}).await
    }
}

pub(crate) async fn run_federation_worker(
    pool: PgPool,
    domain: String,
    shutdown: watch::Receiver<bool>,
    transport: crate::outbound::Transport,
    key: zeroize::Zeroizing<[u8; 32]>,
) -> Result<(), &'static str> {
    // Two origins can progress independently without starving expansion.
    let deliveries = async || {
        let mut stop = shutdown.clone();
        let mut delay = 100;
        while !*stop.borrow() && stop.has_changed().is_ok() {
            match crate::outbound::deliver_one(&pool, &domain, &transport, &key).await {
                Ok(Some(_)) => {
                    delay = 100;
                    continue;
                }
                Ok(None) => {}
                Err(_) => eprintln!("delivery failed"),
            }
            backoff(&mut stop, &mut delay).await;
        }
        Ok(())
    };
    tokio::try_join!(
        run_queues(
            pool.clone(),
            domain.clone(),
            shutdown.clone(),
            SLOTS - 2,
            Some(std::sync::Arc::new(inbox::Federation {
                transport: transport.for_instance(&pool),
                key: key.clone()
            })),
            |_| async {}
        ),
        deliveries(),
        deliveries()
    )?;
    Ok(())
}

async fn backoff(stop: &mut watch::Receiver<bool>, delay: &mut u64) {
    let jitter = getrandom::u32().unwrap_or_default() as u64 % *delay;
    tokio::select! {
        _ = stop.changed() => (),
        _ = tokio::time::sleep(Duration::from_millis(*delay + jitter)) => {}
    }
    *delay = (*delay * 2).min(1000);
}

// One local reader per process. Missed signals are recovered by polling.
pub(crate) static LIVE_READY: tokio::sync::Notify = tokio::sync::Notify::const_new();

async fn publish_live_batch(pool: &PgPool, domain: &str) -> Result<bool, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    crate::database::check_session(&mut conn, domain)
        .await
        .map_err(|e| sqlx::Error::Protocol(e.into()))?;
    // Autocommit must finish before either wakeup. A failed NOTIFY cannot
    // undo the batch or require another publication.
    let published: bool = sqlx::query_scalar("SELECT fedis.publish_live_batch()")
        .fetch_one(&mut *conn)
        .await?;
    if published {
        LIVE_READY.notify_one();
        if sqlx::query("NOTIFY fedis_live")
            .execute(&mut *conn)
            .await
            .is_err()
        {
            eprintln!("live notification failed");
        }
    }
    Ok(published)
}

async fn run_queues<F: Future<Output = ()> + Send + 'static>(
    pool: PgPool,
    domain: String,
    mut shutdown: watch::Receiver<bool>,
    slots: usize,
    federation: Option<std::sync::Arc<inbox::Federation>>,
    handle: impl Fn(i64) -> F,
) -> Result<(), &'static str> {
    let push = crate::push::delivery::Sender::configured()?.map(std::sync::Arc::new);
    let mut queues = Vec::from([
        "expand",
        "incoming_note",
        "incoming_response",
        "actor_update",
        "poll_close",
        "quote_revoke",
        "domain_cleanup",
        "home",
        "search",
        "links",
        "worker_test",
        "notifications",
        "notification_decision",
        "moderation_warning",
        "admin.report",
        "admin.sign_up",
        "remote_alert",
        "mention",
        "quote",
        "favourite",
        "follow",
        "follow_request",
    ]);
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    let media_store = crate::uploads::configured_store().map_err(|_| "invalid media root")?;
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    if media_store.is_some() {
        queues.push("media");
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    let mut cleanup = media::Cleanup::default();
    let mail = crate::mail::Sender::configured()?.map(std::sync::Arc::new);
    let mut next_clean = tokio::time::Instant::now();
    if mail.is_some() {
        queues.push("mail");
    }
    if push.is_some() {
        queues.push("push");
    }
    if federation.is_some() {
        queues.push("incoming_activity");
        queues.push("incoming_flag");
    }
    let mut active = JoinSet::new();
    let mut delay = 100u64;
    while !*shutdown.borrow() && shutdown.has_changed().is_ok() {
        while let Some(result) = active.try_join_next() {
            result.map_err(|_| "worker task failed")?;
        }
        // Only this loop starts handlers. Keep the free slots reserved while
        // the claim commits, including if shutdown arrives during the query.
        let free = slots - active.len();
        if free == 0 {
            active
                .join_next()
                .await
                .unwrap()
                .map_err(|_| "worker task failed")?;
            continue;
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if let Some(store) = &media_store
            && cleanup.due()
            && cleanup.run(&pool, &domain, store.clone()).await.is_err()
        {
            eprintln!("media cleanup failed");
        }
        if tokio::time::Instant::now() >= next_clean {
            next_clean = tokio::time::Instant::now() + Duration::from_secs(10);
            if crate::mail::cleanup(&pool, &domain).await.is_err() {
                eprintln!("mail cleanup failed");
            }
            if let Err(error) = crate::notifications::expire(&pool, &domain).await {
                crate::database::report("alert cleanup", Some(&error));
            }
        }
        // Spend at most one free slot on a short, lease-free live batch
        // before rotating through the leased queues.
        let published = publish_live_batch(&pool, &domain)
            .await
            .unwrap_or_else(|_| {
                eprintln!("live publication failed");
                false
            });
        let mut kind = queues[0];
        let mut jobs = claim(&pool, &domain, kind, free).await;
        for next in &queues[1..] {
            if !matches!(&jobs, Ok(batch) if batch.is_empty()) {
                break;
            }
            kind = *next;
            jobs = claim(&pool, &domain, kind, free).await;
        }
        queues.rotate_left(1);
        match jobs {
            Ok(jobs) if !jobs.is_empty() => {
                delay = 100;
                for job in jobs {
                    let pool = pool.clone();
                    let domain = domain.clone();
                    let work = (kind == "worker_test").then(|| handle(job.work_id));
                    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
                    let store = media_store.clone();
                    let sender = push.clone();
                    let mail = mail.clone();
                    let federation = federation.clone();
                    active.spawn(async move {
                        if kind == "expand" {
                            match inbox::mention(&pool, &domain, &job, federation.as_deref()).await
                            {
                                Ok(true) => return,
                                Ok(false) => (),
                                Err(_) => {
                                    eprintln!("mention lookup failed");
                                    return;
                                }
                            }
                        }
                        if matches!(kind, "incoming_activity" | "incoming_note")
                            && let Some(worker) = &federation
                        {
                            if worker.process(&pool, &domain, &job).await.is_err() {
                                eprintln!("incoming activity failed");
                            }
                            return;
                        }
                        if kind == "mail"
                            && let Some(sender) = mail
                        {
                            if sender.deliver(&pool, &domain, &job).await.is_err() {
                                eprintln!("mail job failed");
                            }
                            return;
                        }
                        if kind == "push"
                            && let Some(sender) = sender
                        {
                            if sender
                                .deliver(&pool, &domain, job.id, job.generation)
                                .await
                                .is_err()
                            {
                                eprintln!("push delivery failed");
                            }
                            return;
                        }
                        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
                        if kind == "media"
                            && let Some(store) = store
                        {
                            if media::run(job, &pool, &domain, store).await.is_err() {
                                eprintln!("media job failed");
                            }
                            return;
                        }
                        if let Some(work) = work {
                            work.await;
                        }
                        if let Err(error) = job
                            .finish(&pool, &domain, async |tx| {
                                if kind == "incoming_flag"
                                    && let Some(worker) = federation
                                {
                                    apply_flag(&job, tx, &worker.transport.policy).await?;
                                    return Ok(None);
                                }
                                process_batch(kind, &job, tx).await
                            })
                            .await
                        {
                            crate::database::report(&format!("{kind} job"), Some(&error));
                        }
                    });
                }
                continue;
            }
            Ok(_) if published => {
                delay = 100;
                continue;
            }
            Err(_) => eprintln!("job claim failed"),
            _ => {}
        }
        backoff(&mut shutdown, &mut delay).await;
    }
    while let Some(result) = active.join_next().await {
        result.map_err(|_| "worker task failed")?;
    }
    Ok(())
}

async fn apply_flag(
    job: &Lease,
    tx: &mut Transaction<'_, Postgres>,
    policy: &std::sync::RwLock<crate::domain_policy::Policy>,
) -> Result<(), sqlx::Error> {
    let sender: String = sqlx::query_scalar("SELECT fedis.flag_sender($1,$2)")
        .bind(job.id)
        .bind(job.generation)
        .fetch_one(&mut **tx)
        .await?;
    let actor =
        url::Url::parse(&sender).map_err(|_| sqlx::Error::Protocol("invalid sender".into()))?;
    let allowed = policy
        .try_read()
        .map_err(|_| sqlx::Error::Protocol("policy unavailable".into()))?
        .check(&actor, &actor, crate::domain_policy::Operation::Report)
        .is_ok();
    sqlx::query("SELECT fedis.apply_flag($1,$2,$3)")
        .bind(job.id)
        .bind(job.generation)
        .bind(allowed)
        .execute(&mut **tx)
        .await?;
    Ok(())
}
