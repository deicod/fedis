use super::*;
use crate::{
    database::{connect, migrate},
    support::Cluster,
};

mod home_locks;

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
        let task = tokio::spawn(run_queues(
            pool,
            "one.test".into(),
            shutdown,
            SLOTS,
            None,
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
async fn incoming_note_dispatch() -> Result<(), sqlx::Error> {
    use serde_json::json;
    let (_cluster, mut admin, pool) = setup().await?;
    let author = "https://peer.test/users/jo";
    sqlx::query("SELECT fedis.cache_actor($1,'jo','peer.test','key','pem',$1 || '/inbox',NULL)")
        .bind(author)
        .execute(&pool)
        .await?;
    let deliver = async |body: &serde_json::Value| {
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT fedis.accept_inbox($1,'key','https://one.test/inbox',$2)"
            )
            .bind(author)
            .bind(body.to_string().into_bytes())
            .fetch_one(&pool)
            .await?
        );
        Ok::<_, sqlx::Error>(())
    };
    let note = json!({
        "type":"Create","actor":author,"id":"https://peer.test/create",
        "object":{"type":"Note","attributedTo":author,"id":"https://peer.test/n",
                  "content":"first","to":[format!("{author}/followers")]}
    });
    // More than a claim page of older jobs, including votes and Questions.
    let mut update = note.clone();
    update["type"] = json!("Update");
    for _ in 0..65 {
        deliver(&update).await?;
    }
    deliver(&json!({"type":"Create","object":{"type":"Note","name":"red","inReplyTo":"poll"}}))
        .await?;
    deliver(&json!({"type":"Create","object":{"type":"Question","content":"poll"}})).await?;
    deliver(&note).await?;
    let old = claim(&pool, "one.test", "incoming_note", 1)
        .await?
        .pop()
        .unwrap();
    // Expire after importing. The raw body and the leased job must survive
    // together, with no visible post until the next successful completion.
    sqlx::query(
        "CREATE FUNCTION public.expire_note() RETURNS void LANGUAGE sql SECURITY DEFINER
         AS $$ UPDATE fedis.jobs SET lease_until=clock_timestamp() WHERE kind='incoming_note' $$",
    )
    .execute(&mut admin)
    .await?;
    assert!(
        !old.finish(&pool, "one.test", async |tx| {
            let result = process_batch("incoming_note", &old, tx).await?;
            sqlx::query("SELECT public.expire_note()")
                .execute(&mut **tx)
                .await?;
            Ok(result)
        })
        .await?
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.posts")
            .fetch_one(&mut admin)
            .await?,
        0
    );
    sqlx::query("SELECT public.expire_note()")
        .execute(&mut admin)
        .await?;
    assert!(
        !old.finish(&pool, "one.test", async |_| panic!("expired"))
            .await?
    );
    deliver(&note).await?;
    let mut rejected = note.clone();
    rejected["actor"] = json!("https://peer.test/other");
    deliver(&rejected).await?;

    let (stop, shutdown) = watch::channel(false);
    let worker = tokio::spawn(run_queues(
        pool,
        "one.test".into(),
        shutdown,
        1,
        None,
        |_| async {},
    ));
    tokio::time::timeout(Duration::from_secs(10), async {
        while sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM fedis.jobs WHERE kind='incoming_note')",
        )
        .fetch_one(&mut admin)
        .await?
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok::<_, sqlx::Error>(())
    })
    .await
    .unwrap()?;
    stop.send(true).unwrap();
    worker.await.unwrap().unwrap();
    let posts: Vec<(String, i64, String)> =
        sqlx::query_as("SELECT object_uri,version,audience FROM fedis.posts")
            .fetch_all(&mut admin)
            .await?;
    assert_eq!(
        posts,
        [("https://peer.test/n".into(), 1, "followers".into())]
    );
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE j.generation=0 AND j.lease_until IS NULL)
         FROM fedis.inbox i LEFT JOIN fedis.jobs j ON j.kind='incoming_activity' AND j.work_id=i.id",
    )
    .fetch_one(&mut admin)
    .await?;
    assert_eq!(counts, (67, 67));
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
    for lease in claim(&pool, "one.test", "incoming_note", 8).await? {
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
        let lease = claim(&pool, "one.test", "incoming_note", 1)
            .await?
            .pop()
            .unwrap();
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

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn expand_creates() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = setup().await?;
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids SELECT n,'https://peer.test/'||n FROM generate_series(70000,70070) n;
         INSERT INTO fedis.accounts(id,kind,username)
            SELECT n,CASE WHEN n=70000 THEN 'local' ELSE 'remote' END,'user'||n
            FROM generate_series(70000,70070) n;
         INSERT INTO fedis.remote_actors(account_id,key_id,public_pem,inbox,shared_inbox)
            SELECT n,'key','pem','https://peer.test/inbox/'||n,
                CASE WHEN n=70065 THEN NULL WHEN n=70064 THEN 'https://peer.test/shared?A'
                     ELSE 'https://peer.test/shared?a' END
            FROM generate_series(70001,70070) n;
         INSERT INTO fedis.local_follows(follower,followed,active)
            SELECT n,70000,n<>70069 FROM generate_series(70001,70069) n;"
    ).execute(&mut admin).await?;
    let create = || {
        sqlx::query_scalar::<_,i64>(
        "SELECT fedis.record_post_event(fedis.insert_text_post(70000,100,'test','test','',false,
            NULL,$1,$2,ARRAY[false,false]))")
    };
    // A replacement follow started earlier but committed after publication.
    let mut concurrent = connect(&_cluster.primary()).await.unwrap();
    let mut pending = concurrent.begin().await?;
    sqlx::raw_sql("DELETE FROM fedis.local_follows WHERE follower=70066;
                   INSERT INTO fedis.local_follows(follower,followed,active) VALUES(70066,70000,true)")
        .execute(&mut *pending).await?;
    let event = create()
        .bind("followers")
        .bind([70001_i64, 70002])
        .fetch_one(&mut admin)
        .await?;
    pending.commit().await?;
    let next = || claim(&pool, "one.test", "expand", 1);
    let first = next().await?.pop().unwrap();
    assert_eq!(first.work_id, event);
    let mut tx = pool.begin().await?;
    assert_eq!(process_batch("expand", &first, &mut tx).await?, Some(0));
    tx.rollback().await?;
    assert!(
        first
            .finish(&pool, "one.test", async |tx| process_batch(
                "expand", &first, tx
            )
            .await)
            .await?
    );
    sqlx::raw_sql(
        "DELETE FROM fedis.local_follows WHERE follower IN (70067,70068);
         INSERT INTO fedis.local_follows(follower,followed,active) VALUES
            (70068,70000,true),(70070,70000,true);
         UPDATE fedis.local_follows SET active=true WHERE follower=70069;",
    )
    .execute(&mut admin)
    .await?;
    let finish = async || -> Result<(), sqlx::Error> {
        let job = next().await?.pop().unwrap();
        assert!(
            job.finish(&pool, "one.test", async |tx| process_batch(
                "expand", &job, tx
            )
            .await)
                .await?
        );
        Ok(())
    };
    finish().await?;
    // Even replay from the beginning keeps existing deliveries and routes.
    sqlx::raw_sql(
        "UPDATE fedis.outbound_creates SET after_id=0,complete=false;
                   SELECT fedis.enqueue('expand',event) FROM fedis.outbound_creates;",
    )
    .execute(&mut admin)
    .await?;
    finish().await?;
    finish().await?;
    let routes = || {
        sqlx::query_as::<_, (String, i64)>(
            "SELECT inbox,count(*) FROM fedis.deliveries d JOIN fedis.delivery_recipients r
         ON d.id=r.delivery WHERE event=$1 GROUP BY d.id ORDER BY inbox",
        )
    };
    assert_eq!(
        routes().bind(event).fetch_all(&mut admin).await?,
        [
            ("https://peer.test/inbox/70001".into(), 1),
            ("https://peer.test/inbox/70002".into(), 1),
            ("https://peer.test/inbox/70065".into(), 1),
            ("https://peer.test/shared?A".into(), 1),
            ("https://peer.test/shared?a".into(), 61),
        ]
    );
    let direct = create()
        .bind("direct")
        .bind([70003_i64, 70004])
        .fetch_one(&mut admin)
        .await?;
    sqlx::query("DELETE FROM fedis.post_recipients WHERE account_id=70004")
        .execute(&mut admin)
        .await?;
    finish().await?;
    assert_eq!(
        routes().bind(direct).fetch_all(&mut admin).await?,
        [("https://peer.test/inbox/70003".into(), 1),]
    );
    let stale = create()
        .bind("direct")
        .bind([70005_i64, 70006])
        .fetch_one(&mut admin)
        .await?;
    let lease = next().await?.pop().unwrap();
    assert_eq!(lease.work_id, stale);
    sqlx::query(
        "WITH edited AS (UPDATE fedis.posts SET version=2 WHERE id=(
        SELECT post_id FROM fedis.post_events WHERE id=$1) RETURNING id,version)
        INSERT INTO fedis.post_events(post_id,version) SELECT * FROM edited",
    )
    .bind(stale)
    .execute(&mut admin)
    .await?;
    assert!(
        !lease
            .finish(&pool, "one.test", async |tx| process_batch(
                "expand", &lease, tx
            )
            .await)
            .await?
    );
    assert!(routes().bind(stale).fetch_all(&mut admin).await?.is_empty());
    assert!(next().await?.is_empty());
    Ok(())
}

async fn delivery_setup() -> Result<(Cluster, sqlx::PgConnection, PgPool), sqlx::Error> {
    let (_cluster, mut admin, pool) = setup().await?;
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids VALUES(70000,'https://one.test/users/alice');
         INSERT INTO fedis.accounts(id,kind,username) VALUES(70000,'local','alice');
         SELECT fedis.record_post_event(fedis.insert_text_post(70000,100,'test','test','',false,
            NULL,'public','{}','{}'));",
    )
    .execute(&mut admin)
    .await?;
    Ok((_cluster, admin, pool))
}

type Attempt = (i64, i64, i64);

async fn reserve(pool: &PgPool) -> Result<Option<Attempt>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM fedis.claim_deliveries(1)")
        .fetch_optional(pool)
        .await
}

async fn finish_send(
    pool: &PgPool,
    (job, token, _): Attempt,
    result: &str,
    delay: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT fedis.finish_delivery($1,$2,$3,$4)")
        .bind(job)
        .bind(token)
        .bind(result)
        .bind(delay)
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn cancel_content() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = delivery_setup().await?;
    sqlx::raw_sql(
        "INSERT INTO fedis.deliveries(event,inbox)
            SELECT event,'https://peer.test/'||n FROM fedis.outbound_creates,generate_series(1,65) n;"
    ).execute(&mut admin).await?;
    let old = reserve(&pool).await?.unwrap();
    sqlx::raw_sql(
        "UPDATE fedis.posts SET deleted_at=now(),version=2,url=NULL,published_at=NULL,
            received_at=NULL,source_text=NULL,content_html=NULL,spoiler_text=NULL,
            sensitive=NULL,audience=NULL;
         SELECT fedis.record_post_event(id) FROM fedis.posts;",
    )
    .execute(&mut admin)
    .await?;
    for _ in 0..2 {
        let job = claim(&pool, "one.test", "expand", 1).await?.pop().unwrap();
        assert!(
            job.finish(&pool, "one.test", async |tx| process_batch(
                "expand", &job, tx
            )
            .await)
                .await?
        );
    }
    assert!(claim(&pool, "one.test", "expand", 1).await?.is_empty());
    assert!(finish_send(&pool, old, "temporary", 0).await?);
    assert_eq!(
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT count(*) FILTER (WHERE event IS NOT NULL AND outcome='permanent'),
                count(*) FILTER (WHERE retirement IS NOT NULL AND outcome='pending')
         FROM fedis.deliveries"
        )
        .fetch_one(&mut admin)
        .await?,
        (65, 65)
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn origin_scheduling() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = delivery_setup().await?;
    sqlx::raw_sql(
        "INSERT INTO fedis.deliveries(event,inbox)
            SELECT event,'https://slow.test/'||n FROM fedis.outbound_creates,generate_series(1,1000) n;
         INSERT INTO fedis.deliveries(event,inbox)
            SELECT event,'https://slow.test:8443/healthy' FROM fedis.outbound_creates;"
    ).execute(&mut admin).await?;
    assert!(claim(&pool, "one.test", "deliver", 4).await?.is_empty());
    let slow = reserve(&pool).await?.unwrap();
    let healthy = reserve(&pool).await?.unwrap();
    assert_eq!(healthy.2, 1001);
    assert!(reserve(&pool).await?.is_none());
    // Race the last completion against an arrival at the same origin.
    let insert = sqlx::query(
        "INSERT INTO fedis.deliveries(event,inbox)
        SELECT event,'https://slow.test:8443/new' FROM fedis.outbound_creates",
    );
    let (done, _) = tokio::try_join!(
        finish_send(&pool, healthy, "sent", 0),
        insert.execute(&mut admin)
    )?;
    assert!(done);
    let next = reserve(&pool).await?.unwrap();
    assert_eq!(next.2, 1002);
    assert!(finish_send(&pool, next, "permanent", 0).await?);
    assert!(reserve(&pool).await?.is_none());
    assert!(finish_send(&pool, slow, "connection", 0).await?);
    let second = reserve(&pool).await?.unwrap();
    assert_ne!(second.2, slow.2);
    assert!(finish_send(&pool, second, "connection", 3600).await?);
    let stats = crate::observe::snapshot(&mut admin).await;
    assert_eq!(stats["peers_cooling"], 1);
    assert_eq!(stats["archive_failed"], false);
    assert!(!stats.to_string().contains("slow.test"));
    crate::database::check(&pool, "one.test").await.unwrap();
    sqlx::query(
        "INSERT INTO fedis.deliveries(event,inbox)
        SELECT event,'https://slow.test/new' FROM fedis.outbound_creates",
    )
    .execute(&mut admin)
    .await?;
    assert!(reserve(&pool).await?.is_none());
    let cooled: bool = sqlx::query_scalar(
        "SELECT run_at>now()+interval '59 minutes' FROM fedis.jobs WHERE kind='deliver'",
    )
    .fetch_one(&mut admin)
    .await?;
    assert!(cooled);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn delivery_budget() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = delivery_setup().await?;
    sqlx::raw_sql(
        "INSERT INTO fedis.deliveries(event,inbox)
            SELECT event,'https://peer.test/first' FROM fedis.outbound_creates;",
    )
    .execute(&mut admin)
    .await?;
    let first = reserve(&pool).await?.unwrap();
    assert!(finish_send(&pool, first, "temporary", 0).await?);
    assert!(reserve(&pool).await?.is_none());
    sqlx::query(
        "INSERT INTO fedis.deliveries(event,inbox)
        SELECT event,'https://peer.test/second' FROM fedis.outbound_creates",
    )
    .execute(&mut admin)
    .await?;
    let other = reserve(&pool).await?.unwrap();
    assert_ne!(first.2, other.2);
    assert!(finish_send(&pool, other, "permanent", 0).await?);
    assert!(reserve(&pool).await?.is_none());
    sqlx::raw_sql(
        "UPDATE fedis.deliveries SET due=now();
        UPDATE fedis.jobs SET run_at=now() WHERE kind='deliver'",
    )
    .execute(&mut admin)
    .await?;
    for _ in 2..=6 {
        let lost = reserve(&pool).await?.unwrap();
        assert_eq!(lost.2, first.2);
        sqlx::query("UPDATE fedis.jobs SET lease_until=now() WHERE kind='deliver'")
            .execute(&mut admin)
            .await?;
        assert!(!finish_send(&pool, lost, "sent", 0).await?);
    }
    assert!(reserve(&pool).await?.is_none());
    let results: Vec<(String, i32)> =
        sqlx::query_as("SELECT outcome,attempts FROM fedis.deliveries ORDER BY id")
            .fetch_all(&mut admin)
            .await?;
    assert_eq!(
        results,
        vec![("exhausted".into(), 6), ("permanent".into(), 1)]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn note_addressing_and_grants() -> Result<(), sqlx::Error> {
    use serde_json::json;
    let (_cluster, mut admin, pool) = setup().await?;
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids VALUES (70000,'https://one.test/users/alice'),
            (70001,'https://peer.test/bob'),(70002,'https://peer.test/carol');
         INSERT INTO fedis.accounts(id,kind,username) VALUES
            (70000,'local','alice'), (70001,'remote','bob'),(70002,'remote','carol');
         INSERT INTO fedis.remote_actors(account_id,key_id,public_pem,inbox)
            SELECT id,'key','pem',actor_uri || '/inbox' FROM fedis.account_ids WHERE id>70000;
         INSERT INTO fedis.local_follows(follower,followed,active) VALUES(70001,70000,true);",
    )
    .execute(&mut admin)
    .await?;
    let public = "https://www.w3.org/ns/activitystreams#Public";
    let followers = "https://one.test/users/alice/followers";
    for (audience, to, cc) in [
        ("public", json!([public]), json!([followers])),
        ("unlisted", json!([followers]), json!([public])),
        ("followers", json!([followers]), json!([])),
        ("direct", json!([]), json!([])),
    ] {
        let open = matches!(audience, "public" | "unlisted");
        let recipients = if open { vec![] } else { vec![70002_i64] };
        let event: i64 = sqlx::query_scalar(
            "SELECT fedis.record_post_event(fedis.insert_text_post(
                70000,100,'test','test','',false,NULL,$1,$2,
                array_fill(false,ARRAY[cardinality($2::bigint[])])))",
        )
        .bind(audience)
        .bind(recipients)
        .fetch_one(&mut admin)
        .await?;
        let payload: String =
            sqlx::query_scalar("SELECT payload::text FROM fedis.outbound_creates WHERE event=$1")
                .bind(event)
                .fetch_one(&mut admin)
                .await?;
        assert!(!payload.contains("peer.test"));
        let doc: serde_json::Value = serde_json::from_str(&payload).unwrap();
        for layer in [&doc, &doc["object"]] {
            assert_eq!(layer["to"], to);
            assert_eq!(layer["cc"], cc);
        }
        for (reader, allowed) in [
            (None, open),
            (Some("https://peer.test/bob"), audience != "direct"),
            (Some("https://peer.test/carol"), true),
        ] {
            let note: Option<String> = sqlx::query_scalar("SELECT fedis.read_note($1,$2)")
                .bind(doc["object"]["id"].as_str())
                .bind(reader)
                .fetch_one(&pool)
                .await?;
            assert_eq!(note.is_some(), allowed);
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn home_batches() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = setup().await?;
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids SELECT n,'https://one.test/'||n FROM generate_series(70000,70070) n;
         INSERT INTO fedis.accounts(id,kind,username,suspended)
            SELECT n,'local','user'||n,n=70002 FROM generate_series(70000,70070) n;
         INSERT INTO fedis.users(email,state) VALUES ('a@one.test','active'),('b@one.test','disabled');
         INSERT INTO fedis.account_memberships(account_id,user_id,role)
            SELECT n,CASE WHEN n=70003 THEN 2 ELSE 1 END,'owner' FROM generate_series(70000,70070) n;
         INSERT INTO fedis.local_blocks VALUES (70000,70004),(70005,70000);
         INSERT INTO fedis.local_follows(follower,followed,active)
            SELECT n,70000,n<>70001 FROM generate_series(70001,70070) n;"
    ).execute(&mut admin).await?;
    let publish = |ms: i64| {
        sqlx::query(
            "SELECT fedis.enqueue('home',fedis.record_post_event(fedis.insert_text_post(
          70000,$1,'text','text','',false,NULL,'followers','{}','{}')))",
        )
        .bind(ms)
    };
    publish(200).execute(&mut admin).await?;
    let next = || claim(&pool, "one.test", "home", 1);
    let first = next().await?.pop().unwrap();
    let mut tx = pool.begin().await?;
    assert_eq!(process_batch("home", &first, &mut tx).await?, Some(0));
    tx.rollback().await?;
    let counts = || {
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT (SELECT count(*) FROM fedis.home_entries),(SELECT count(*) FROM fedis.home_progress)",
        )
    };
    assert_eq!(counts().fetch_one(&mut admin).await?, (0, 0));
    let started = std::time::Instant::now();
    assert!(
        first
            .finish(&pool, "one.test", async |tx| process_batch(
                "home", &first, tx
            )
            .await)
            .await?
    );
    eprintln!(
        "home batch (64 scanned, 60 inserted): {:?}",
        started.elapsed()
    );
    assert_eq!(counts().fetch_one(&mut admin).await?, (60, 1));
    let drain = async || {
        while let Some(job) = next().await?.pop() {
            assert!(
                job.finish(&pool, "one.test", async |tx| process_batch(
                    "home", &job, tx
                )
                .await)
                    .await?
            );
        }
        Ok::<_, sqlx::Error>(())
    };
    drain().await?;
    assert_eq!(counts().fetch_one(&mut admin).await?, (65, 0));
    // Replay the entire event, then deliver an older post after a newer one.
    sqlx::query("SELECT fedis.enqueue('home',$1)")
        .bind(first.work_id)
        .execute(&mut admin)
        .await?;
    publish(100).execute(&mut admin).await?;
    drain().await?;
    assert_eq!(counts().fetch_one(&mut admin).await?, (130, 0));
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT bool_and(account_id>=70006) FROM fedis.home_entries")
            .fetch_one(&mut admin)
            .await?
    );
    sqlx::raw_sql(
        "INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,source_text,content_html,audience)
         SELECT n,70000,'https://one.test/'||n,'url',now(),now()-interval '1 day','text','text','public'
         FROM generate_series(80000,80253) n;
         INSERT INTO fedis.home_entries SELECT 70006,n FROM generate_series(80000,80253) n;"
    ).execute(&mut admin).await?;
    publish(300).execute(&mut admin).await?;
    drain().await?;
    assert_eq!(
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT count(*),min(post_id) FROM fedis.home_entries WHERE account_id=70006"
        )
        .fetch_one(&mut admin)
        .await?,
        (256, 80001)
    );
    // A burst crosses the write budget, then decays into the dead band.
    let mode =
        || sqlx::query_scalar::<_, bool>("SELECT pull FROM fedis.home_authors WHERE author=70000");
    sqlx::query("UPDATE fedis.posts SET received_at=now() WHERE id BETWEEN 80000 AND 80059")
        .execute(&mut admin)
        .await?;
    publish(400).execute(&mut admin).await?;
    drain().await?;
    assert!(mode().fetch_one(&mut admin).await?);
    assert_eq!(counts().fetch_one(&mut admin).await?, (195 + 253, 0));
    sqlx::query("UPDATE fedis.posts SET received_at=now()-interval '1 day' WHERE id BETWEEN 80040 AND 80059")
        .execute(&mut admin).await?;
    publish(500).execute(&mut admin).await?;
    drain().await?;
    assert!(mode().fetch_one(&mut admin).await?);
    sqlx::query("UPDATE fedis.posts SET received_at=now()-interval '1 day' WHERE id BETWEEN 80000 AND 80039")
        .execute(&mut admin).await?;
    publish(600).execute(&mut admin).await?;
    drain().await?;
    assert!(!mode().fetch_one(&mut admin).await?);
    assert_eq!(counts().fetch_one(&mut admin).await?, (260 + 252, 0));
    // A tombstone removes the same post from both pages, including readers
    // who have since unfollowed and would be missed by another follower scan.
    sqlx::raw_sql(
        "DELETE FROM fedis.local_follows;
         UPDATE fedis.posts SET deleted_at=now(),version=2,url=NULL,published_at=NULL,
            received_at=NULL,source_text=NULL,content_html=NULL,spoiler_text=NULL,
            sensitive=NULL,audience=NULL WHERE id=(SELECT max(id) FROM fedis.posts);
         SELECT fedis.enqueue('home',fedis.record_post_event(id)) FROM fedis.posts WHERE deleted_at IS NOT NULL;"
    ).execute(&mut admin).await?;
    drain().await?;
    assert_eq!(counts().fetch_one(&mut admin).await?, (195 + 252, 0));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn live_batches() -> Result<(), sqlx::Error> {
    let (cluster, mut admin, pool) = setup().await?;
    let mut other = connect(&cluster.primary()).await.unwrap();
    let mut listener = sqlx::postgres::PgListener::connect_with(&pool).await?;
    listener.listen("fedis_live").await?;
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids SELECT n,'https://one.test/'||n FROM generate_series(70000,70002) n;
         INSERT INTO fedis.accounts(id,kind,username) SELECT n,'local','user'||n FROM generate_series(70000,70002) n;"
    ).execute(&mut admin).await?;
    let create = |author: i64| {
        sqlx::query_scalar::<_, i64>(
            "SELECT fedis.insert_text_post($1,100,'test','test','',false,NULL,'direct','{70001}','{true}')",
        ).bind(author)
    };
    let publish = || publish_live_batch(&pool, "one.test");
    let checkpoint = || {
        sqlx::query_as::<_, (i64,i64)>(
        "SELECT last_position,(SELECT count(*) FROM fedis.live_changes WHERE batch_position IS NOT NULL)
         FROM fedis.live_counter")
    };

    let mut aborted = other.begin().await?;
    create(70000).fetch_one(&mut *aborted).await?;
    assert!(!publish().await?);
    aborted.rollback().await?;

    // The lower change ID commits second. A competing publisher cannot
    // advance the log while the first publisher holds an uncommitted batch.
    let mut late = other.begin().await?;
    let first = create(70000).fetch_one(&mut *late).await?;
    let second = create(70002).fetch_one(&mut admin).await?;
    let mut batch = pool.begin().await?;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT fedis.publish_live_batch()")
            .fetch_one(&mut *batch)
            .await?
    );
    assert!(!publish().await?);
    assert_eq!(checkpoint().fetch_one(&mut admin).await?, (0, 0));
    batch.rollback().await?;
    assert!(
        tokio::time::timeout(Duration::from_millis(100), listener.recv())
            .await
            .is_err()
    );
    assert!(publish().await?);
    let wake = tokio::time::timeout(Duration::from_secs(2), listener.recv())
        .await
        .unwrap()?;
    assert!(wake.payload().is_empty());
    assert_eq!(checkpoint().fetch_one(&mut admin).await?, (1, 1));
    late.commit().await?;

    // Span two pages with one object's revisions, then erase its audience.
    for _ in 2..=64 {
        sqlx::query("UPDATE fedis.posts SET version=version+1 WHERE id=$1")
            .bind(first)
            .execute(&mut admin)
            .await?;
    }
    sqlx::query(
        "UPDATE fedis.posts SET deleted_at=now(),version=65,url=NULL,published_at=NULL,
            received_at=NULL,source_text=NULL,content_html=NULL,spoiler_text=NULL,
            sensitive=NULL,language=NULL,audience=NULL WHERE id=$1",
    )
    .bind(first)
    .execute(&mut admin)
    .await?;
    sqlx::query("DELETE FROM fedis.post_recipients WHERE post_id=$1")
        .bind(first)
        .execute(&mut admin)
        .await?;
    assert!(publish().await?);
    assert_eq!(checkpoint().fetch_one(&mut admin).await?, (2, 65));
    assert!(publish().await?);
    assert!(!publish().await?);
    assert_eq!(checkpoint().fetch_one(&mut admin).await?, (3, 66));
    let rows: Vec<(i64,i64,i64,String)> = sqlx::query_as(
        "SELECT batch_position,post_id,version,event FROM fedis.live_changes ORDER BY batch_position,id")
        .fetch_all(&mut admin).await?;
    let mut expected = vec![
        (1, second, 1, "create".into()),
        (2, first, 1, "create".into()),
    ];
    expected.extend((2..=64).map(|v| (2, first, v, "edit".into())));
    expected.push((3, first, 65, "delete".into()));
    assert_eq!(rows, expected);
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT previous_audience='direct' AND previous_recipients='{70001}' FROM fedis.live_changes WHERE event='delete'")
        .fetch_one(&mut admin).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn live_readers() -> Result<(), sqlx::Error> {
    use crate::live::{Change, Reader, Update};
    use tokio::time::{sleep, timeout};
    let (cluster, mut admin, pool) = setup().await?;
    let second = PgPool::connect_with(
        cluster
            .primary()
            .username("fedis_runtime")
            .application_name("second-reader"),
    )
    .await?;
    let publish = async |id: i64| {
        sqlx::query("INSERT INTO fedis.live_changes(post_id,version,event) VALUES ($1,1,'create')")
            .bind(id)
            .execute(&mut connect(&cluster.primary()).await.unwrap())
            .await?;
        sqlx::query_scalar::<_, bool>("SELECT fedis.publish_live_batch()")
            .fetch_one(&pool)
            .await
    };
    let batch = |id| {
        Update::Batch(vec![Change {
            target: id,
            recipient_id: None,
            version: 1,
            event: "create".into(),
            previous_audience: None,
            previous_recipients: None,
        }])
    };
    assert!(publish(1).await?);
    let mut a = Reader::start(pool.clone(), "one.test".into()).await?;
    let mut b = Reader::start(second, "one.test".into()).await?;
    let exercise = async {
        // Both readers are waiting when a publication omits both signals.
        let (first, second, _) = tokio::try_join!(a.next(), b.next(), async {
            sleep(Duration::from_millis(100)).await;
            assert!(publish(2).await?);
            Ok(())
        })?;
        assert_eq!(first, batch(2));
        assert_eq!(second, first);

        let listener = || {
            sqlx::query_scalar::<_, i32>(
                "SELECT pid FROM pg_stat_activity WHERE application_name='second-reader' AND query ILIKE '%LISTEN%fedis_live%'",
            )
        };
        let pid = listener().fetch_one(&mut admin).await?;
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT pg_terminate_backend($1,2000)")
                .bind(pid)
                .fetch_one(&mut admin)
                .await?
        );
        assert!(publish(3).await?);
        while listener()
            .fetch_optional(&mut admin)
            .await?
            .is_none_or(|new| new == pid)
        {
            sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(a.next().await?, batch(3));
        assert_eq!(b.next().await?, batch(3));

        assert!(publish(4).await?);
        assert_eq!(a.next().await?, batch(4));
        sqlx::query("UPDATE fedis.live_batches SET published=now()-interval '6 minutes'")
            .execute(&mut admin)
            .await?;
        assert!(!publish_live_batch(&pool, "one.test").await?);
        assert!(publish(5).await?);
        assert_eq!(b.next().await?, Update::ReconnectAndResync);
        assert_eq!(a.next().await?, batch(5));

        // One oversized batch is immediately outside the retained range.
        sqlx::query(
            "INSERT INTO fedis.live_changes(post_id,version,event,previous_recipients)
            VALUES(6,2,'delete',array_fill(1::bigint,ARRAY[524288]))",
        )
        .execute(&mut admin)
        .await?;
        assert!(publish_live_batch(&pool, "one.test").await?);
        assert_eq!(a.next().await?, Update::ReconnectAndResync);
        assert_eq!(b.next().await?, Update::ReconnectAndResync);
        assert!(publish(7).await?);
        assert_eq!(a.next().await?, batch(7));
        assert_eq!(b.next().await?, batch(7));
        Ok(())
    };
    timeout(Duration::from_secs(12), exercise)
        .await
        .expect("readers stalled")
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn search_records() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = setup().await?;
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids VALUES (70000,'https://one.test/a'),(70001,'https://two.test/b');
         INSERT INTO fedis.accounts(id,kind,username) VALUES(70000,'local','a'),(70001,'remote','b');
         INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
            audience,source_text,content_html,spoiler_text)
         SELECT n,70000,'post'||n,'url',now(),now(),
            CASE n WHEN 80001 THEN 'direct' WHEN 80002 THEN 'unlisted'
                WHEN 80003 THEN 'followers' ELSE 'public' END,'first','rendered','warning'
         FROM generate_series(80000,80064) n;
         INSERT INTO fedis.post_quotes VALUES(80000,'post80001',80001,NULL,'pending');
         UPDATE fedis.posts SET source_text='private' WHERE id=80001;
         INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,audience,content_html)
            VALUES(90000,70001,'remote','url',now(),now(),'public','<p>caf&eacute; &#233; &#xE9;</p>');
         DO $$ BEGIN
            ASSERT fedis.search_plain_text('&amp;lt; &unknown; &#0; &auml;')='&lt; &unknown; � ä';
            ASSERT (SELECT count(*) FROM fedis.post_search)=65;
            ASSERT NOT EXISTS (SELECT FROM fedis.public_search);
            INSERT INTO fedis.interactions(account_id,post_id,kind) VALUES(70000,90000,'bookmark');
            INSERT INTO fedis.remote_documents VALUES(90000,1,'[{\"name\":\"caption\"}]');
            ASSERT (SELECT terms=to_tsvector('simple','café é é caption') FROM fedis.post_search WHERE post_id=90000);
            UPDATE fedis.posts SET spoiler_text=repeat('word ',30000) WHERE id=90000;
            ASSERT (SELECT oversized AND terms=''::tsvector FROM fedis.post_search WHERE post_id=90000);
            DELETE FROM fedis.interactions WHERE post_id=90000;
            ASSERT NOT EXISTS (SELECT FROM fedis.post_search WHERE post_id=90000);
         END $$;
         UPDATE fedis.accounts SET indexable=true WHERE id=70000;"
    ).execute(&mut admin).await?;
    // Two boost writers can hold SHARE on the original at the same time.
    let mut other = connect(&_cluster.primary()).await.unwrap();
    let mut reader = other.begin().await?;
    sqlx::query("SELECT id FROM fedis.posts WHERE id=90000 FOR SHARE")
        .execute(&mut *reader)
        .await?;
    sqlx::raw_sql(
        "BEGIN;
         SET LOCAL lock_timeout='1s';
         SELECT id FROM fedis.posts WHERE id=90000 FOR SHARE;
         INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
            audience,content_html,boost_of_id)
         VALUES(91000,70000,'boost','url',now(),now(),'public','',90000);
         DO $$ BEGIN
            ASSERT EXISTS (SELECT FROM fedis.post_search WHERE post_id=90000);
            ASSERT NOT EXISTS (SELECT FROM fedis.post_search WHERE post_id=91000);
         END $$;
         ROLLBACK;",
    )
    .execute(&mut admin)
    .await?;
    reader.rollback().await?;
    let run = async |job: &Lease| {
        job.finish(&pool, "one.test", async |tx| {
            process_batch("search", job, tx).await
        })
        .await
    };
    let next = async || {
        claim(&pool, "one.test", "search", 1)
            .await
            .unwrap()
            .pop()
            .unwrap()
    };
    assert!(run(&next().await).await?);
    sqlx::raw_sql(
        "DO $$ BEGIN
            ASSERT (SELECT count(*) FROM fedis.public_search)=61;
            ASSERT NOT EXISTS (SELECT FROM fedis.public_search WHERE terms @@ to_tsquery('simple','private'));
            ASSERT (SELECT terms=to_tsvector('simple','warning first') FROM fedis.public_search WHERE post_id=80000);
         END $$;
         BEGIN;
         INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
            audience,source_text,content_html)
         SELECT n,70000,'post'||n,'url',now(),now(),'public','ordinary','ordinary'
         FROM generate_series(91000,93000) n;
         SELECT gin_clean_pending_list('fedis.public_search_terms');
         ANALYZE fedis.posts; ANALYZE fedis.post_search; ANALYZE fedis.accounts;"
    ).execute(&mut admin).await?;
    let plan: Vec<String> = sqlx::query_scalar(
        "EXPLAIN SELECT post_id FROM fedis.public_search WHERE terms @@ plainto_tsquery('simple','rare')"
    ).fetch_all(&mut admin).await?;
    assert!(
        plan.iter().any(|line| line.contains("public_search_terms")),
        "{plan:?}"
    );
    let stale = next().await;
    sqlx::raw_sql(
        "ROLLBACK;
         UPDATE fedis.accounts SET indexable=false WHERE id=70000;
         DO $$ BEGIN
            ASSERT EXISTS (SELECT FROM fedis.post_search WHERE public_entry);
            ASSERT NOT EXISTS (SELECT FROM fedis.public_search);
         END $$;
         UPDATE fedis.posts SET source_text='edited',version=2 WHERE id=80064;
         SELECT fedis.set_poll(80064,'{\"options\":[\"yes\",\"no\"],\"multiple\":false,\"hide_totals\":false,\"expires_in\":600}');
         UPDATE fedis.jobs SET lease_until=now() WHERE kind='search' AND lease_until IS NOT NULL;"
    ).execute(&mut admin).await?;
    assert!(!run(&stale).await?);
    for _ in 0..3 {
        assert!(run(&next().await).await?);
    }
    sqlx::raw_sql(
        "DO $$ BEGIN
            ASSERT NOT EXISTS (SELECT FROM fedis.search_batches);
            ASSERT NOT EXISTS (SELECT FROM fedis.post_search WHERE public_entry);
            ASSERT (SELECT terms=to_tsvector('simple','warning edited yes no') FROM fedis.post_search WHERE post_id=80064);
            UPDATE fedis.posts SET deleted_at=now(),version=3,url=NULL,published_at=NULL,received_at=NULL,
                source_text=NULL,content_html=NULL,spoiler_text=NULL,sensitive=NULL,audience=NULL WHERE id=80064;
            ASSERT NOT EXISTS (SELECT FROM fedis.post_search WHERE post_id=80064);
         END $$;"
    ).execute(&mut admin).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn mail_expiry_and_invalidation() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = setup().await?;
    sqlx::raw_sql(
        "SELECT fedis.provision_owner('a@one.test','alex',sha256('handoff'));
         SELECT fedis.start_session(sha256('session'));
         INSERT INTO fedis.users(email,handoff_digest,handoff_expires_at,recovery_link,recovery_deadline)
            SELECT n||'@one.test',sha256('old'),now(),sha256('old'),now() FROM generate_series(1,70) n;
         INSERT INTO fedis.appeal_keys SELECT id,sha256(id::text::bytea),now() FROM fedis.users WHERE id>1;
         INSERT INTO fedis.appeal_keys VALUES(1,sha256('active'),now()+interval '10 minutes');"
    ).execute(&mut admin).await?;
    let issue = async || {
        let mut tx = pool.begin().await?;
        sqlx::raw_sql(
            "SELECT fedis.send_confirmation(sha256('session'),'a@one.test',sha256('handoff'),sha256('code'));
             SELECT fedis.queue_mail('a@one.test','enroll',sha256('code'),sha256('session'),repeat('x',40)::bytea)"
        ).execute(&mut *tx).await?;
        tx.commit().await
    };
    issue().await?;
    let claim_one = async || {
        claim(&pool, "one.test", "mail", 1)
            .await
            .unwrap()
            .pop()
            .unwrap()
    };
    let prepare = async |job: &Lease| {
        sqlx::query("SELECT * FROM fedis.prepare_mail($1,$2)")
            .bind(job.id)
            .bind(job.generation)
            .fetch_optional(&pool)
            .await
            .unwrap()
            .is_some()
    };
    let job = claim_one().await;
    assert!(claim(&pool, "one.test", "mail", 1).await?.is_empty());
    assert!(prepare(&job).await);
    // Each batch should leave the live confirmation, appeal and provisioning history alone.
    for expected in [6, 0] {
        crate::mail::cleanup(&pool, "one.test").await?;
        let counts: (i64, i64, i64) = sqlx::query_as(
            "SELECT count(handoff_digest),count(recovery_link),
                    (SELECT count(*) FROM fedis.appeal_keys WHERE user_id>1)
             FROM fedis.users WHERE id>1",
        )
        .fetch_one(&mut admin)
        .await?;
        assert_eq!(counts, (expected, expected, expected));
        assert!(prepare(&job).await);
    }
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM fedis.appeal_keys WHERE user_id=1)
            AND EXISTS(SELECT FROM fedis.provisioning_history WHERE user_id=1)"
        )
        .fetch_one(&mut admin)
        .await?
    );
    sqlx::query("UPDATE fedis.users SET mail_until=now() WHERE id=1")
        .execute(&mut admin)
        .await?;
    assert!(!prepare(&job).await);
    issue().await?;
    let job = claim_one().await;
    sqlx::query("SELECT fedis.sign_out(sha256('session'),NULL)")
        .execute(&pool)
        .await?;
    assert!(!prepare(&job).await);
    sqlx::query("SELECT fedis.start_session(sha256('session'))")
        .execute(&pool)
        .await?;
    issue().await?;
    let job = claim_one().await;
    sqlx::query("SELECT fedis.reissue_handoff(1,sha256('new'))")
        .execute(&mut admin)
        .await?;
    assert!(!prepare(&job).await);
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT NOT EXISTS(SELECT FROM fedis.jobs WHERE kind='mail')
            AND NOT EXISTS(SELECT FROM fedis.mail_outbox)
            AND (SELECT mail_digest IS NULL AND handoff_digest=sha256('new') FROM fedis.users WHERE id=1)"
    ).fetch_one(&mut admin).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn incoming_activity_lease() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = setup().await?;
    sqlx::raw_sql(
        r#"SELECT fedis.provision_owner('a@one.test','alice',sha256('handoff'));
         UPDATE fedis.users SET state='active',handoff_digest=NULL,handoff_expires_at=NULL;
         SELECT fedis.cache_actor('https://peer.test/bob','bob','peer.test','k','pem','https://peer.test/inbox',NULL);
         SELECT fedis.accept_inbox('https://peer.test/bob','k','https://one.test/inbox',
            convert_to('{"type":"Follow","id":"https://peer.test/f","actor":"https://peer.test/bob","object":"https://one.test/users/alice"}','UTF8'));
         CREATE FUNCTION public.expire_activity() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN UPDATE fedis.jobs SET lease_until=clock_timestamp() WHERE kind='incoming_activity'; RETURN NULL; END $$;
         CREATE TRIGGER expire_activity AFTER DELETE ON fedis.inbox FOR EACH ROW EXECUTE FUNCTION public.expire_activity();"#,
    ).execute(&mut admin).await?;
    let claim_one = async || {
        claim(&pool, "one.test", "incoming_activity", 1)
            .await
            .unwrap()
            .pop()
            .unwrap()
    };
    let step = async |job: &Lease| {
        sqlx::query("SELECT * FROM fedis.inbox_step($1,$2,NULL,NULL)")
            .bind(job.id)
            .bind(job.generation)
            .execute(&pool)
            .await
    };
    let stale = claim_one().await;
    assert!(step(&stale).await.is_err());
    sqlx::raw_sql("DROP TRIGGER expire_activity ON fedis.inbox; UPDATE fedis.jobs SET lease_until=now() WHERE kind='incoming_activity'")
        .execute(&mut admin).await?;
    let current = claim_one().await;
    step(&stale).await?;
    let counts = async |db: &mut sqlx::PgConnection| {
        sqlx::query_as::<_, (i64, i64, i64)>(
            "SELECT (SELECT count(*) FROM fedis.inbox),(SELECT count(*) FROM fedis.local_follows),
        (SELECT count(*) FROM fedis.deliveries WHERE reply IS NOT NULL)",
        )
        .fetch_one(db)
        .await
        .unwrap()
    };
    assert_eq!(counts(&mut admin).await, (1, 0, 0));
    step(&current).await?;
    assert_eq!(counts(&mut admin).await, (0, 1, 1));
    Ok(())
}
