use super::*;
use crate::{
    database::{connect, migrate},
    support::Cluster,
};

async fn setup() -> Result<(Cluster, sqlx::PgConnection, PgPool), sqlx::Error> {
    let cluster = Cluster::start(19);
    let mut admin = connect(&cluster.primary()).await.unwrap();
    sqlx::raw_sql(
        "CREATE ROLE fedis_migrator LOGIN;
        CREATE ROLE fedis_runtime LOGIN;
        CREATE ROLE fedis_operator NOLOGIN;
        CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;",
    )
    .execute(&mut admin)
    .await?;
    migrate(&cluster.primary().username("fedis_migrator"), "one.test")
        .await
        .unwrap();
    let pool = PgPool::connect_with(cluster.primary().username("fedis_runtime")).await?;
    Ok((cluster, admin, pool))
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn competing_workers() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = setup().await?;
    sqlx::raw_sql(
        "INSERT INTO fedis.jobs(kind,work_id) SELECT 'home',n FROM generate_series(1,130) n;
         INSERT INTO fedis.jobs(kind,work_id) VALUES ('notify',1);
         CREATE TABLE public.effects (work bigint PRIMARY KEY);
         GRANT INSERT ON public.effects TO fedis_runtime;
         CREATE FUNCTION public.expire_fixture() RETURNS void LANGUAGE sql SECURITY DEFINER
            AS $$ UPDATE fedis.jobs SET lease_until = clock_timestamp() - interval '1 second'
                  WHERE kind = 'notify' $$;",
    )
    .execute(&mut admin)
    .await?;
    assert!(claim(&pool, "one.test", "home", 0).await?.is_empty());
    let (a, b) = tokio::try_join!(
        claim(&pool, "one.test", "home", usize::MAX),
        claim(&pool, "one.test", "home", 100)
    )?;
    assert_eq!((a.len(), b.len()), (64, 64));
    let mut work: Vec<_> = a.iter().chain(&b).map(|job| job.work_id).collect();
    work.sort_unstable();
    assert_eq!(work, (1..=128).collect::<Vec<_>>());
    assert_eq!(claim(&pool, "one.test", "home", 1).await?[0].work_id, 129);

    let old = claim(&pool, "one.test", "notify", 1).await?.pop().unwrap();
    assert_eq!(old.generation, 1);
    assert!(claim(&pool, "one.test", "notify", 1).await?.is_empty());
    sqlx::query("UPDATE fedis.jobs SET lease_until = clock_timestamp() + interval '30 seconds' WHERE kind='notify'")
        .execute(&mut admin).await?;
    assert!(old.renew(&pool).await?);
    assert!(sqlx::query_scalar::<_,bool>("SELECT lease_until > clock_timestamp() + interval '30 seconds' FROM fedis.jobs WHERE kind='notify'")
        .fetch_one(&mut admin).await?);

    // Force expiry after the local write. Both writes must roll back.
    assert!(
        !old.finish(&pool, "one.test", async |tx| {
            sqlx::query("INSERT INTO public.effects VALUES (1)")
                .execute(&mut **tx)
                .await?;
            sqlx::query("SELECT public.expire_fixture()")
                .execute(&mut **tx)
                .await?;
            Ok(None)
        })
        .await?
    );
    assert!(old.renew(&pool).await?);
    sqlx::query("SELECT public.expire_fixture()")
        .execute(&mut admin)
        .await?;
    assert!(!old.renew(&pool).await?);
    assert!(
        !old.finish(&pool, "one.test", async |_| panic!("expired"))
            .await?
    );
    let current = claim(&pool, "one.test", "notify", 1).await?.pop().unwrap();
    assert_eq!((current.id, current.generation), (old.id, 2));
    assert!(!old.renew(&pool).await?);
    assert!(
        !old.finish(&pool, "one.test", async |_| panic!("stale"))
            .await?
    );
    assert!(
        current
            .finish(&pool, "one.test", async |_| Ok(Some(3600)))
            .await?
    );
    assert!(!current.renew(&pool).await?);
    assert!(claim(&pool, "one.test", "notify", 1).await?.is_empty());
    sqlx::query("UPDATE fedis.jobs SET run_at = clock_timestamp() WHERE kind='notify'")
        .execute(&mut admin)
        .await?;
    let retry = claim(&pool, "one.test", "notify", 1).await?.pop().unwrap();
    assert_eq!(retry.generation, 3);
    assert!(
        retry
            .finish(&pool, "one.test", async |tx| {
                sqlx::query("INSERT INTO public.effects VALUES (1)")
                    .execute(&mut **tx)
                    .await?;
                Ok(None)
            })
            .await?
    );
    assert!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.effects) AND NOT EXISTS(SELECT FROM fedis.jobs WHERE kind='notify')")
        .fetch_one(&mut admin).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn bounded_restart_and_drain() -> Result<(), sqlx::Error> {
    use std::sync::Arc;
    use tokio::{
        sync::{Semaphore, mpsc},
        time::timeout,
    };
    let (cluster, mut admin, pool) = setup().await?;
    sqlx::query("INSERT INTO fedis.jobs(kind,work_id) SELECT 'worker_test',n FROM generate_series(1,5) n UNION ALL SELECT 'unknown',1")
        .execute(&mut admin).await?;
    assert!(claim(&pool, "other.test", "worker_test", 4).await.is_err());
    let gate = Arc::new(Semaphore::new(0));
    let (started, mut starts) = mpsc::unbounded_channel();
    let launch = |pool| {
        let (stop, shutdown) = watch::channel(false);
        let gate = gate.clone();
        let started = started.clone();
        let task = tokio::spawn(run_test_queue(
            pool,
            "one.test".into(),
            shutdown,
            move |id| {
                let gate = gate.clone();
                let started = started.clone();
                async move {
                    started.send(id).unwrap();
                    gate.acquire().await.unwrap().forget();
                }
            },
        ));
        (stop, task)
    };
    let limit = Duration::from_secs(5);
    let (_stop, first) = launch(pool.clone());
    for _ in 0..4 {
        timeout(limit, starts.recv()).await.unwrap().unwrap();
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.jobs WHERE generation=1")
            .fetch_one(&mut admin)
            .await?,
        4
    );
    assert!(sqlx::query_scalar::<_,bool>("SELECT bool_and(xact_start IS NULL AND state='idle') FROM pg_stat_activity WHERE usename='fedis_runtime'")
        .fetch_one(&mut admin).await?);
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    timeout(limit, pool.close()).await.unwrap();

    let replacement = PgPool::connect_with(cluster.primary().username("fedis_runtime")).await?;
    let (stop, second) = launch(replacement);
    assert_eq!(timeout(limit, starts.recv()).await.unwrap(), Some(5));
    sqlx::query("UPDATE fedis.jobs SET lease_until=clock_timestamp() WHERE work_id<5 AND kind='worker_test'")
        .execute(&mut admin).await?;
    for _ in 0..3 {
        timeout(limit, starts.recv()).await.unwrap().unwrap();
    }
    stop.send(true).unwrap();
    gate.add_permits(4);
    timeout(limit, second).await.unwrap().unwrap().unwrap();
    let remaining: Vec<(String, i64)> =
        sqlx::query_as("SELECT kind,generation FROM fedis.jobs ORDER BY kind")
            .fetch_all(&mut admin)
            .await?;
    assert_eq!(
        remaining,
        [("unknown".into(), 0), ("worker_test".into(), 1)]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn concurrent_create_receipts() -> Result<(), sqlx::Error> {
    use serde_json::json;
    let (_cluster, mut admin, pool) = setup().await?;
    sqlx::raw_sql(
        "SELECT fedis.provision_owner(n || '@one.test',n,repeat('x',32)::bytea)
         FROM unnest(ARRAY['alice','bob','carol']) n;
         UPDATE fedis.users SET state='active',handoff_digest=NULL,handoff_expires_at=NULL;",
    )
    .execute(&mut admin)
    .await?;
    let author = "https://peer.test/users/jo";
    let doc = json!({
        "id":"https://peer.test/notes/1#create","actor":author,"type":"Create",
        "object":{"type":"Note","attributedTo":author,"id":"https://peer.test/notes/1",
                  "content":"@carol", "to":["https://one.test/users/alice"]}
    });
    let deliver = async |sender: &str, path: &str, body: &serde_json::Value| {
        let ok: bool = sqlx::query_scalar("SELECT fedis.accept_inbox($1,$2,$3,$4)")
            .bind(sender)
            .bind(format!("{sender}#key"))
            .bind(format!("https://one.test{path}/inbox"))
            .bind(body.to_string().into_bytes())
            .fetch_one(&pool)
            .await?;
        assert!(ok);
        Ok::<_, sqlx::Error>(())
    };
    for path in ["", "/users/alice", "/users/bob", "/users/bob", ""] {
        deliver(author, path, &doc).await?;
    }
    let mut tasks = tokio::task::JoinSet::new();
    for lease in claim(&pool, "one.test", "inbox", 8).await? {
        let pool = pool.clone();
        tasks.spawn(async move {
            lease
                .finish(&pool, "one.test", async |tx| {
                    let recorded: bool = sqlx::query_scalar("SELECT fedis.record_create($1)")
                        .bind(lease.work_id)
                        .fetch_one(&mut **tx)
                        .await?;
                    assert!(recorded);
                    Ok(None)
                })
                .await
        });
    }
    assert_eq!(tasks.len(), 5);
    while let Some(done) = tasks.join_next().await {
        assert!(done.unwrap()?);
    }

    let mut changed = doc.clone();
    changed["object"]["content"] = json!("tampered");
    let mut reassigned = doc.clone();
    reassigned["object"]["id"] = json!("https://peer.test/notes/2");
    let mut envelope = doc.clone();
    envelope["extra"] = json!(true);
    let mut foreign = doc.clone();
    foreign["id"] = json!("https://peer.test/notes/3#create");
    foreign["object"]["id"] = json!("https://one.test/notes/3");
    let mut expanded = doc.clone();
    expanded["id"] = json!("https://peer.test/notes/4#create");
    expanded["object"]["id"] = json!("https://peer.test/notes/4");
    expanded["cc"] = json!("https://www.w3.org/ns/activitystreams#Public");
    for (sender, body) in [
        (author, &expanded),
        ("https://peer.test/users/relay", &doc),
        (author, &changed),
        (author, &reassigned),
        (author, &envelope),
        (author, &foreign),
    ] {
        deliver(sender, "/users/carol", body).await?;
        let lease = claim(&pool, "one.test", "inbox", 1).await?.pop().unwrap();
        assert!(
            lease
                .finish(&pool, "one.test", async |tx| {
                    let recorded: bool = sqlx::query_scalar("SELECT fedis.record_create($1)")
                        .bind(lease.work_id)
                        .fetch_one(&mut **tx)
                        .await?;
                    assert!(!recorded);
                    Ok(None)
                })
                .await?
        );
    }
    let rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT username,silent FROM fedis.incoming_recipients r
         JOIN fedis.accounts a ON a.id=r.recipient ORDER BY username",
    )
    .fetch_all(&mut admin)
    .await?;
    assert_eq!(rows, [("alice".into(), false), ("bob".into(), true)]);
    let notes: Vec<String> = sqlx::query_scalar("SELECT audience FROM fedis.incoming_notes")
        .fetch_all(&mut admin)
        .await?;
    assert_eq!(notes, ["limited"]);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.incoming_activities")
            .fetch_one(&mut admin)
            .await?,
        1
    );
    Ok(())
}
