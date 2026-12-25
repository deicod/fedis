//! Publishing, both workers and home reads take profiles in ID order and the
//! author's row in home_authors last.
use super::*;
use sqlx::AssertSqlSafe;

const AUTHOR: i64 = 70000;

/// AUTHOR and the given number of readers. Everybody follows the
/// first three and a few also want an alert for each post.
pub(super) async fn setup(
    readers: i64,
) -> Result<(Cluster, sqlx::PgConnection, PgPool), sqlx::Error> {
    let (cluster, mut admin, pool) = super::setup().await?;
    sqlx::raw_sql(AssertSqlSafe(format!(
        "INSERT INTO fedis.account_ids SELECT n,'https://one.test/users/user'||n
            FROM generate_series(70000,70000+{readers}) n;
         INSERT INTO fedis.accounts(id,kind,username)
            SELECT id,'local','user'||id FROM fedis.account_ids;
         INSERT INTO fedis.users(email,state) VALUES('all@one.test','active');
         INSERT INTO fedis.account_memberships(account_id,user_id,role)
            SELECT id,1,'owner' FROM fedis.accounts;
         INSERT INTO fedis.oauth_applications(client_id,secret_digest,name,callbacks,scopes)
            VALUES('app',sha256('app'),'app','{{urn:ietf:wg:oauth:2.0:oob}}','{{read,write,follow}}');
         INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,
                grant_generation,callback,scopes)
            SELECT sha256(account_id::text::bytea),sha256(('code'||account_id)::bytea),m.id,a.id,
                a.grant_generation,a.callbacks[1],a.scopes
            FROM fedis.account_memberships m, fedis.oauth_applications a WHERE a.client_id='app';
         INSERT INTO fedis.local_follows(follower,followed,active,notify)
            SELECT a.id,f,true,a.id<70008 FROM fedis.accounts a, generate_series(70000,70002) f
            WHERE a.id<>f;"
    )))
    .execute(&mut admin)
    .await?;
    Ok((cluster, admin, pool))
}

fn publish(author: i64, audience: &str, recipients: &str, quoted: Option<i64>) -> String {
    let quoted = quoted.map_or("NULL".into(), |id| id.to_string());
    format!(
        "SELECT fedis.publish(sha256('{author}'),NULL,'text','',false,NULL,
            '{audience}','{{{recipients}}}',NULL,{quoted}) IS NOT NULL"
    )
}

pub(super) async fn work(
    pool: &PgPool,
    job: Lease,
    kind: &'static str,
) -> Result<bool, sqlx::Error> {
    job.finish(pool, "one.test", async |tx| {
        process_batch(kind, &job, tx).await
    })
    .await
}

/// A queue's next batch, or a statement that reports its own success.
#[derive(Clone)]
pub(super) enum Side {
    Job(&'static str),
    Sql(String),
}

impl Side {
    pub(super) async fn run(self, pool: PgPool) -> Result<bool, sqlx::Error> {
        match self {
            Side::Job(kind) => {
                let job = claim(&pool, "one.test", kind, 1).await?.pop().unwrap();
                work(&pool, job, kind).await
            }
            Side::Sql(query) => {
                sqlx::query_scalar(AssertSqlSafe(query))
                    .fetch_one(&pool)
                    .await
            }
        }
    }
}

/// Hold the gate while each side starts and either finishes or waits for a
/// lock, then open it. Report whether the last side could finish before that.
/// With others behind it the first side has to wait for the gate.
pub(super) async fn cross(
    cluster: &Cluster,
    pool: &PgPool,
    gate: &str,
    sides: Vec<Side>,
) -> Result<(bool, Vec<Result<bool, sqlx::Error>>), sqlx::Error> {
    let mut holder = connect(&cluster.primary()).await.unwrap();
    let mut watch = connect(&cluster.primary()).await.unwrap();
    let mut tx = sqlx::Connection::begin(&mut holder).await?;
    sqlx::raw_sql(AssertSqlSafe(gate.to_owned()))
        .execute(&mut *tx)
        .await?;
    let alone = sides.len() == 1;
    let mut running: Vec<tokio::task::JoinHandle<_>> = Vec::new();
    for side in sides {
        running.push(tokio::spawn(side.run(pool.clone())));
        while !running.last().unwrap().is_finished()
            && sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM pg_stat_activity WHERE wait_event_type='Lock'",
            )
            .fetch_one(&mut watch)
            .await?
                < running.iter().filter(|side| !side.is_finished()).count() as i64
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            alone || !running[0].is_finished(),
            "nothing stopped the first side: {gate}"
        );
    }
    let free = running.last().unwrap().is_finished();
    tx.commit().await?;
    let mut results = Vec::new();
    for side in running {
        results.push(side.await.unwrap());
    }
    Ok((free, results))
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn home_lock_order() -> Result<(), sqlx::Error> {
    let (cluster, mut admin, pool) = setup(3).await?;
    let quoted: i64 = sqlx::query_scalar("SELECT fedis.publish(sha256('70002'),NULL,'text','',false,NULL,'public','{}',NULL,NULL,'public')")
        .fetch_one(&pool)
        .await?;
    // Reader 70002 keeps a full window. Its oldest entry is a tombstone that
    // the next rebuild trims while the worker removes it.
    let tombstone = "INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,
            received_at,source_text,content_html,audience)
         SELECT n,70000,'https://one.test/'||n,'url',now(),now()-interval '1 day','text','text','public'
         FROM generate_series(80000,80256) n;
         INSERT INTO fedis.home_entries SELECT r,n FROM generate_series(70001,70002) r,
            generate_series(80000,80255) n ON CONFLICT DO NOTHING;
         UPDATE fedis.local_follows SET home_generation=1,missing_through=0 WHERE followed=70000;
         UPDATE fedis.posts SET deleted_at=now(),version=2,url=NULL,published_at=NULL,
            received_at=NULL,source_text=NULL,content_html=NULL,spoiler_text=NULL,
            sensitive=NULL,audience=NULL WHERE id=80000;
         SELECT fedis.enqueue('home',fedis.record_post_event(80000));";
    let post = "SELECT fedis.enqueue('home',e),fedis.enqueue('notifications',e)
        FROM fedis.record_post_event(fedis.insert_text_post(70000,
            (extract(epoch FROM clock_timestamp())*1000)::bigint,
            'text','text','',false,NULL,'public','{}','{}')) e;";
    let on_demand = format!("{post} UPDATE fedis.home_authors SET pull=true;");
    let profile = |id: i64| format!("SELECT FROM fedis.accounts WHERE id={id} FOR NO KEY UPDATE");
    let pair = "SELECT pg_advisory_xact_lock(hashtextextended('70000:70003',0))".to_owned();
    let follow =
        "SELECT FROM fedis.local_follows WHERE follower=70001 AND followed=70000 FOR UPDATE";
    let home = || Side::Job("home");
    let direct = |from, to: &str| Side::Sql(publish(from, "direct", to, None));
    let sql = |query: &str| Side::Sql(query.into());
    let mut failures = Vec::new();
    for (name, work, gate, first, second, independent) in [
        (
            "author publishes during a batch",
            post,
            profile(70001),
            home(),
            direct(AUTHOR, "70002"),
            true,
        ),
        (
            "author publishes during a switch",
            &on_demand,
            profile(70001),
            home(),
            direct(AUTHOR, "70002"),
            true,
        ),
        (
            "batch starts while the author publishes",
            post,
            pair,
            direct(AUTHOR, "70002,70003"),
            home(),
            false,
        ),
        (
            "reader writes to a reader",
            post,
            profile(70002),
            home(),
            direct(70003, "70002"),
            false,
        ),
        (
            "reader writes during notifications",
            post,
            profile(70002),
            Side::Job("notifications"),
            direct(70003, "70002"),
            false,
        ),
        (
            "reader quotes a reader",
            post,
            profile(70002),
            home(),
            Side::Sql(publish(70003, "public", "", Some(quoted))),
            false,
        ),
        (
            "reader follows a reader",
            post,
            profile(70002),
            home(),
            sql(
                "SELECT (fedis.local_relationship(sha256('70003'),70002,'follow',NULL,NULL)::jsonb->>'following')::boolean",
            ),
            false,
        ),
        (
            "reader reports a reader",
            post,
            profile(70002),
            home(),
            sql(
                "SELECT code=200 FROM fedis.submit_report(sha256('70003'),70002,'{}','','other','{}')",
            ),
            false,
        ),
        (
            "rebuild during a deletion",
            tombstone,
            follow.into(),
            home(),
            sql("SELECT fedis.rebuild_home(sha256('70002')) IS NOT NULL"),
            true,
        ),
    ] {
        sqlx::raw_sql(AssertSqlSafe(format!("DELETE FROM fedis.jobs; {work}")))
            .execute(&mut admin)
            .await?;
        let (free, results) = cross(&cluster, &pool, &gate, vec![first, second]).await?;
        if !results.iter().all(|r| matches!(r, Ok(true))) || (independent && !free) {
            failures.push(format!("{name}: finished early {free}, {results:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT pull FROM fedis.home_authors WHERE author=70000")
            .fetch_one(&mut admin)
            .await?
    );

    // A decision that commits while the post waits still refuses it.
    for (gate, code) in [
        (
            "INSERT INTO fedis.local_blocks VALUES(70002,70000);
          SELECT pg_advisory_xact_lock(hashtextextended('70000:70002',0))",
            "22023",
        ),
        (
            "UPDATE fedis.accounts SET suspended=true WHERE id=70001",
            "22023",
        ),
        (
            "UPDATE fedis.accounts SET suspended=true WHERE id=70000",
            "42501",
        ),
    ] {
        let to = if gate.contains("70002") {
            "70002"
        } else {
            "70001"
        };
        let (_, mut results) = cross(&cluster, &pool, gate, vec![direct(AUTHOR, to)]).await?;
        let refused = results.remove(0).unwrap_err();
        assert_eq!(refused.as_database_error().unwrap().code().unwrap(), code);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn publish_during_home_work() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = setup(69).await?;
    // Sixty recent posts cross the write budget with 69 readers. Old ones
    // leave room to switch back.
    sqlx::raw_sql(
        "INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,source_text,content_html,audience)
         SELECT n,70000+n%3,'https://one.test/'||n,'url',now(),now()-interval '1 day','text','text','unlisted'
         FROM generate_series(80000,80179) n;",
    )
    .execute(&mut admin)
    .await?;
    for on_demand in [false, true, false, true, false] {
        sqlx::query("UPDATE fedis.posts SET received_at=now()-CASE WHEN $1 THEN interval '0' ELSE interval '1 day' END WHERE id<80180")
            .bind(on_demand)
            .execute(&mut admin)
            .await?;
        let (done, publishing) = tokio::sync::watch::channel(());
        let mut sides = tokio::task::JoinSet::new();
        for author in 70000..70003 {
            let (writer, done) = (pool.clone(), done.clone());
            let others: Vec<_> = (70000..70003).rev().filter(|id| *id != author).collect();
            let others = format!("{},{}", others[0], others[1]);
            sides.spawn(async move {
                for (audience, to) in [
                    ("public", ""),
                    ("direct", &*others),
                    ("unlisted", ""),
                    ("direct", &others),
                    ("followers", ""),
                ] {
                    let quoted = (audience == "public").then_some(80000 + (author + 1) % 3);
                    let post = Side::Sql(publish(author, audience, to, quoted));
                    assert!(post.run(writer.clone()).await?);
                }
                drop(done);
                Ok::<_, sqlx::Error>(())
            });
            let (pool, publishing) = (pool.clone(), publishing.clone());
            sides.spawn(async move {
                let query = format!("SELECT fedis.rebuild_home(sha256('{author}')) IS NOT NULL");
                while publishing.has_changed().is_ok() {
                    assert!(Side::Sql(query.clone()).run(pool.clone()).await?);
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Ok(())
            });
        }
        drop(done);
        for kind in ["home", "home", "notifications", "notifications"] {
            let (pool, publishing) = (pool.clone(), publishing.clone());
            sides.spawn(async move {
                loop {
                    let last = publishing.has_changed().is_err();
                    let Some(job) = claim(&pool, "one.test", kind, 1).await?.pop() else {
                        if last {
                            return Ok(());
                        }
                        tokio::time::sleep(Duration::from_millis(1)).await;
                        continue;
                    };
                    assert!(work(&pool, job, kind).await?);
                }
            });
        }
        while let Some(side) = sides.join_next().await {
            side.unwrap()?;
        }
        let state: (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM fedis.home_authors WHERE pull=$1),
                (SELECT count(*) FROM fedis.jobs WHERE kind IN ('home','notifications'))",
        )
        .bind(on_demand)
        .fetch_one(&mut admin)
        .await?;
        assert_eq!(state, (3, 0));
    }
    // Both paths together still give every reader the same page.
    for (reader, amount) in [(70000, 75), (70002, 75), (70003, 45), (70069, 45)] {
        let (mut page, mut below) = (Vec::new(), None);
        loop {
            // Like the server, skip candidates without a readable post.
            let next: Vec<(i64, bool)> = sqlx::query_as(
                "SELECT candidate,coalesce(NOT blocked AND (audience_name<>'direct' OR addressed OR author=viewer),false)
                 FROM fedis.home_page(sha256($1::text::bytea),80179,$2,false,40,40,'{}',false,false,false)",
            )
            .bind(reader)
            .bind(below)
            .fetch_all(&pool)
            .await?;
            let Some((last, _)) = next.last() else { break };
            below = Some(*last);
            page.extend(
                next.iter()
                    .filter(|(_, readable)| *readable)
                    .map(|(id, _)| *id),
            );
        }
        let expected: Vec<i64> = sqlx::query_scalar(
            "SELECT id FROM fedis.posts p WHERE id>80179 AND (audience<>'direct' OR author_id=$1
                OR EXISTS (SELECT FROM fedis.post_recipients WHERE post_id=p.id AND account_id=$1))
             ORDER BY id DESC",
        )
        .bind(reader)
        .fetch_all(&mut admin)
        .await?;
        assert_eq!(expected.len(), amount);
        assert_eq!(page, expected, "home of {reader}");
    }
    Ok(())
}
