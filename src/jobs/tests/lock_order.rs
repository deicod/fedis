//! Relationships, posts, home and the jobs that write alerts take profiles
//! before posts, follows, likes and quotes. Nobody waits for a running job, and
//! no worker waits for a post that somebody changes.
use super::home_locks::{Side, cross, setup, work};
use super::*;
use sqlx::AssertSqlSafe;

const SAM: &str = "https://peer.test/users/sam";
/// Everything a relationship, a reaction or a post asks a worker to do here.
const KINDS: [&str; 9] = [
    "follow",
    "follow_request",
    "home",
    "notifications",
    "favourite",
    "quote",
    "mention",
    "remote_alert",
    "poll_close",
];

/// Remote people whose activities arrive through `public.receive`.
async fn peers(admin: &mut sqlx::PgConnection, names: &[&str]) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::raw_sql(
        "CREATE FUNCTION public.receive(doc jsonb) RETURNS boolean
         LANGUAGE plpgsql SECURITY DEFINER AS $$
         DECLARE
             work bigint;
             done boolean;
         BEGIN
             INSERT INTO fedis.inbox(sender,key_id,target,body)
                 VALUES(doc->>'actor','key','https://one.test/inbox',convert_to(doc::text,'UTF8'))
                 RETURNING id INTO work;
             done := CASE WHEN doc->>'type'='Delete' THEN fedis.delete_note(work)
                 WHEN doc->>'type'='Create' THEN fedis.record_vote(work)
                 WHEN 'Like' IN (doc->>'type',doc#>>'{object,type}') THEN fedis.record_reaction(work)
                 ELSE fedis.record_follow(work) END;
             DELETE FROM fedis.inbox WHERE id=work;
             RETURN done;
         END $$;",
    )
    .execute(&mut *admin)
    .await?;
    let mut found = Vec::new();
    for name in names {
        let id = sqlx::query_scalar(
            "SELECT fedis.cache_actor('https://peer.test/users/'||$1,$1,'peer.test','key','pem',
                'https://peer.test/users/'||$1||'/inbox',NULL)",
        )
        .bind(name)
        .fetch_one(&mut *admin)
        .await?;
        found.push(id);
    }
    Ok(found)
}

fn receive(doc: serde_json::Value) -> String {
    format!("SELECT public.receive('{doc}')")
}

fn relate(actor: i64, peer: i64, op: &str) -> Side {
    Side::Sql(format!(
        "SELECT fedis.local_relationship(sha256('{actor}'),{peer},'{op}',NULL,
            CASE '{op}' WHEN 'follow' THEN true END) IS NOT NULL"
    ))
}

fn boost(actor: i64, post: i64, adding: bool) -> String {
    format!("SELECT fedis.change_boost(sha256('{actor}'),{post},{adding})>0")
}

fn delete(author: i64, post: i64) -> Side {
    Side::Sql(format!(
        "SELECT count(*)=1 FROM fedis.delete_status({post},sha256('{author}'))"
    ))
}

/// Do whatever is due until nothing is left.
async fn drain(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut idle = false;
    while !idle {
        idle = true;
        for kind in KINDS {
            for job in claim(pool, "one.test", kind, 64).await? {
                idle = false;
                assert!(work(pool, job, kind).await?);
            }
        }
    }
    Ok(())
}

/// Home and alerts only show what still exists, and every poll has ended in time.
async fn leftovers(admin: &mut sqlx::PgConnection) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT 'home of '||account_id FROM fedis.home_entries JOIN fedis.posts p ON p.id=post_id
            WHERE p.deleted_at IS NOT NULL
         UNION ALL
         SELECT n.kind||' for '||recipient_id FROM fedis.notifications n WHERE CASE
            WHEN n.kind IN ('follow','follow_request') THEN NOT EXISTS (SELECT FROM fedis.local_follows
                WHERE notification_event=n.source_event_id AND active=(n.kind='follow'))
            WHEN n.kind='favourite' AND NOT EXISTS (SELECT FROM fedis.interactions
                WHERE id=n.source_event_id) THEN true
            WHEN n.kind='mention' AND NOT EXISTS (SELECT FROM fedis.post_recipients
                WHERE (post_id,account_id)=(n.post_id,n.recipient_id) AND mentioned) THEN true
            ELSE EXISTS (SELECT FROM fedis.posts p WHERE p.id=n.post_id AND p.deleted_at IS NOT NULL)
                OR (n.kind IN ('reblog','quote') AND EXISTS (SELECT FROM fedis.posts p
                    WHERE p.id=n.source_event_id AND p.deleted_at IS NOT NULL)) END
         UNION ALL
         SELECT 'poll of '||q.post_id FROM fedis.polls q JOIN fedis.post_events e USING(post_id)
            JOIN fedis.outbound_creates c ON c.event=e.id
            WHERE q.expires_at<=now() AND c.final_poll IS NULL
         UNION ALL
         SELECT 'job '||kind FROM fedis.jobs WHERE kind=ANY($1) AND kind<>'poll_close'",
    )
    .bind(KINDS)
    .fetch_all(admin)
    .await
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn crossings() -> Result<(), sqlx::Error> {
    // Everybody follows 70000, 70001 and 70002.
    let (cluster, mut admin, pool) = setup(4).await?;
    let sam = peers(&mut admin, &["sam"]).await?[0];
    let mut post = async |query: &str| {
        sqlx::query_scalar::<_, i64>(AssertSqlSafe(query.to_owned()))
            .fetch_one(&mut admin)
            .await
    };
    let new = |author: i64, more: &str| {
        format!(
            "SELECT fedis.publish(sha256('{author}'),NULL,'text','',false,NULL,'public','{{}}'{more})"
        )
    };
    let mut posts = Vec::new();
    for _ in 0..16 {
        posts.push(post(&new(70000, "")).await?);
    }
    let newest = post(&new(70000, "")).await?;
    let pair = [post(&new(70001, "")).await?, post(&new(70002, "")).await?];
    let busy = post(&new(70002, "")).await?;
    let poll = ",NULL,NULL,'manual','{\"options\":[\"red\",\"blue\"],\"expires_in\":3600,
        \"multiple\":false,\"hide_totals\":false}'";
    let mut polls = Vec::new();
    for _ in 0..3 {
        polls.push(post(&new(70001, poll)).await?);
    }
    let question = format!("https://one.test/users/user70001/statuses/{}", polls[0]);
    let quote = post(&new(70003, &format!(",NULL,{},'public'", posts[3]))).await?;
    let mut boosts = Vec::new();
    for (actor, target) in [(70003, posts[1]), (70003, posts[2]), (70002, posts[5])] {
        boosts.push(
            post(&format!(
                "SELECT fedis.change_boost(sha256('{actor}'),{target},true)"
            ))
            .await?,
        );
    }
    let remote: Vec<i64> = vec![90001, 90002];
    sqlx::raw_sql(AssertSqlSafe(format!(
        "CREATE TABLE public.open_poll AS SELECT id FROM fedis.polls WHERE post_id={};
         GRANT SELECT ON public.open_poll TO fedis_runtime;",
        polls[0]
    )))
    .execute(&mut admin)
    .await?;
    sqlx::raw_sql(AssertSqlSafe(format!(
        "UPDATE fedis.accounts SET locked=true WHERE id=70001;
         INSERT INTO fedis.local_follows(follower,followed,active,notify) VALUES(70003,{sam},true,true);
         INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,content_html,audience)
            SELECT n,{sam},'{SAM}/'||n,'url',now(),now(),'text','public' FROM generate_series(90001,90002) n;
         INSERT INTO fedis.interactions(account_id,post_id,kind)
            SELECT 70003,n,'favourite' FROM unnest(ARRAY[{},{}]) n;",
        posts[0], posts[6]
    )))
    .execute(&mut admin)
    .await?;

    // Nobody here hears of the boost of a remote post.
    let boosted = boost(70003, remote[1], true);
    assert!(Side::Sql(boosted).run(pool.clone()).await?);
    tokio::time::timeout(Duration::from_secs(20), drain(&pool))
        .await
        .expect("the worker comes to an end")?;

    // A worker cannot have the profile while others read it.
    let shared = |id: i64| format!("SELECT FROM fedis.accounts WHERE id={id} FOR SHARE;");
    let ended = |post: i64| {
        format!(
            "UPDATE fedis.polls SET started_at=now()-interval '1 hour',
                expires_at=now()-interval '1 second' WHERE post_id={post}"
        )
    };
    let changing = |id: i64| format!("SELECT FROM fedis.posts WHERE id={id} FOR UPDATE");
    let follow = |follower: i64, active: bool| {
        format!(
            "DELETE FROM fedis.local_blocks; DELETE FROM fedis.local_follows
                WHERE follower={follower} AND followed=70001; DELETE FROM fedis.jobs;
             INSERT INTO fedis.local_follows(follower,followed,active) VALUES({follower},70001,{active});
             INSERT INTO fedis.local_follow_versions VALUES({follower},70001,1)
                ON CONFLICT (follower,followed) DO UPDATE SET generation=1;"
        )
    };
    let asked = |n: i64| {
        serde_json::json!({"id":format!("{SAM}#f{n}"),"actor":SAM,"type":"Follow",
        "object":"https://one.test/users/user70001"})
    };
    // A new request of the same person counts up.
    let request = |n: i64| {
        format!(
            "DELETE FROM fedis.local_blocks; DELETE FROM fedis.local_follows WHERE follower={sam};
             DELETE FROM fedis.local_follow_versions WHERE follower={sam};
             DELETE FROM fedis.deliveries; DELETE FROM fedis.incoming_follows; {};",
            receive(asked(n))
        )
    };
    let job = |kind: &str, post: i64| {
        format!("SELECT fedis.enqueue('{kind}',id) FROM fedis.post_events WHERE post_id={post};")
    };
    let liked = |post: i64| {
        format!(
            "SELECT fedis.enqueue('favourite',id) FROM fedis.interactions WHERE post_id={post};"
        )
    };
    let sql = |query: String| Side::Sql(query);
    let gone = |n: i64| {
        sql(receive(
            serde_json::json!({"id":format!("{SAM}#d{n}"),"actor":SAM,
            "type":"Delete","object":format!("{SAM}/{n}")}),
        ))
    };
    let vote = serde_json::json!({"type":"Create","actor":SAM,"to":"https://one.test/users/user70001",
        "id":format!("{SAM}#votes/1/activity"),"object":{"type":"Note","id":format!("{SAM}#votes/1"),
        "attributedTo":SAM,"name":"red","inReplyTo":question,"to":"https://one.test/users/user70001"}});
    let like = serde_json::json!({"id":format!("{SAM}#l1"),"actor":SAM,"type":"Like",
        "object":format!("https://one.test/users/user70000/statuses/{}", posts[11])});
    let (alert, ask) = (Side::Job("follow"), Side::Job("follow_request"));
    let (home, notify) = (Side::Job("home"), Side::Job("notifications"));

    let mut failures = Vec::new();
    for (name, before, gate, sides) in [
        (
            "leaving",
            follow(70003, true),
            shared(70001),
            vec![alert.clone(), relate(70003, 70001, "unfollow")],
        ),
        (
            "wanting alerts",
            follow(70003, true),
            shared(70001),
            vec![alert.clone(), relate(70003, 70001, "follow")],
        ),
        (
            "removing a follower",
            follow(70003, true),
            shared(70001),
            vec![alert.clone(), relate(70001, 70003, "remove_from_followers")],
        ),
        (
            "blocking a follower",
            follow(70003, true),
            shared(70001),
            vec![alert.clone(), relate(70001, 70003, "block")],
        ),
        (
            "accepting",
            follow(70003, false),
            shared(70001),
            vec![ask.clone(), relate(70001, 70003, "authorize")],
        ),
        (
            "rejecting",
            follow(70003, false),
            shared(70001),
            vec![ask.clone(), relate(70001, 70003, "reject")],
        ),
        (
            "accepting a remote follow",
            request(1),
            shared(70001),
            vec![ask.clone(), relate(70001, sam, "authorize")],
        ),
        (
            "rejecting a remote follow",
            request(2),
            shared(70001),
            vec![ask.clone(), relate(70001, sam, "reject")],
        ),
        (
            "blocking a remote follower",
            request(3),
            shared(70001),
            vec![ask.clone(), relate(70001, sam, "block")],
        ),
        (
            "a remote follow is taken back",
            request(4),
            shared(70001),
            vec![
                ask.clone(),
                sql(receive(serde_json::json!({"id":format!("{SAM}#u4"),
                "actor":SAM,"type":"Undo","object":asked(4)}))),
            ],
        ),
        (
            "deleting a post while its like is announced",
            liked(posts[0]),
            shared(70000),
            vec![Side::Job("favourite"), delete(70000, posts[0])],
        ),
        (
            "taking back a like",
            liked(posts[6]),
            shared(70000),
            vec![
                Side::Job("favourite"),
                sql(format!(
                    "SELECT fedis.change_interaction(sha256('70003'),{},'favourite',false)",
                    posts[6]
                )),
            ],
        ),
        (
            "deleting a boosted post",
            job("notifications", boosts[0]),
            shared(70000),
            vec![notify.clone(), delete(70000, posts[1])],
        ),
        (
            "taking back a boost",
            job("notifications", boosts[1]),
            shared(70000),
            vec![notify.clone(), sql(boost(70003, posts[2], false))],
        ),
        (
            "deleting a quoted post",
            format!("SELECT fedis.enqueue('quote',{quote});"),
            shared(70000),
            vec![Side::Job("quote"), delete(70000, posts[3])],
        ),
        (
            "deleting a post while home fills",
            job("home", posts[4]),
            shared(70001),
            vec![home.clone(), delete(70000, posts[4])],
        ),
        (
            "taking back a boost while home fills",
            job("home", boosts[2]),
            shared(70000),
            vec![home.clone(), sql(boost(70002, posts[5], false))],
        ),
        (
            "deleting a post while readers are told",
            job("notifications", posts[7]),
            shared(70001),
            vec![notify.clone(), delete(70000, posts[7])],
        ),
        (
            "a remote post is deleted while readers are told",
            format!(
                "SELECT fedis.enqueue('notifications',fedis.record_post_event({}));",
                remote[0]
            ),
            shared(70003),
            vec![notify.clone(), gone(remote[0])],
        ),
        (
            "a remote post is deleted while a mention is announced",
            format!(
                "INSERT INTO fedis.post_recipients(post_id,account_id,mentioned) VALUES({},70002,true);",
                remote[1]
            ),
            shared(70002),
            vec![Side::Job("mention"), gone(remote[1])],
        ),
        // Both batches need the other author as a reader.
        (
            "two followers of each other delete at once",
            job("home", pair[0]) + &job("home", pair[1]),
            shared(70001) + &shared(70002),
            vec![
                home.clone(),
                home.clone(),
                delete(70001, pair[0]),
                delete(70002, pair[1]),
            ],
        ),
        // The rebuild adds the newest post before the one that disappears.
        (
            "deleting a post during a batch and a rebuild",
            job("home", posts[8])
                + "UPDATE fedis.local_follows SET home_generation=NULL,
                rebuilt_at=CASE followed WHEN 70000 THEN NULL ELSE now() END WHERE follower=70003;
                DELETE FROM fedis.home_entries WHERE account_id=70003;",
            format!("INSERT INTO fedis.home_entries VALUES(70003,{newest})"),
            vec![
                sql("SELECT fedis.rebuild_home(sha256('70003')) IS NOT NULL".into()),
                home.clone(),
                delete(70000, posts[8]),
            ],
        ),
        // A batch waits for the replying reader and holds the asking one.
        (
            "replying to a poll during a vote and a batch",
            job("home", posts[9]),
            shared(70002),
            vec![
                home.clone(),
                sql(receive(vote)),
                sql(new(70002, &format!(",{}", polls[0])) + " IS NOT NULL"),
            ],
        ),
        (
            "a poll ends while its post is deleted",
            ended(polls[1]),
            format!(
                "SELECT FROM fedis.polls WHERE post_id={} FOR UPDATE",
                polls[1]
            ),
            vec![delete(70001, polls[1]), Side::Job("poll_close")],
        ),
        (
            "a poll ends while its post changes",
            ended(polls[2]),
            changing(polls[2]),
            vec![Side::Job("poll_close")],
        ),
        // A worker moves on without a post that somebody is changing.
        (
            "home meets a changing post",
            job("home", posts[12])
                + &format!("DELETE FROM fedis.home_entries WHERE post_id={}", posts[12]),
            changing(posts[12]),
            vec![home.clone()],
        ),
        (
            "readers meet a changing post",
            job("notifications", posts[13])
                + &format!(
                    "DELETE FROM fedis.notifications WHERE post_id={}",
                    posts[13]
                ),
            changing(posts[13]),
            vec![notify.clone()],
        ),
        (
            "a like meets a changing post",
            format!(
                "INSERT INTO fedis.interactions(account_id,post_id,kind)
                VALUES(70003,{},'favourite');",
                posts[14]
            ),
            changing(posts[14]),
            vec![Side::Job("favourite")],
        ),
        (
            "an edit names somebody else",
            job("notifications", posts[15])
                + &format!(
                    "INSERT INTO fedis.post_recipients(post_id,account_id,mentioned) VALUES({},70001,true);",
                    posts[15]
                ),
            shared(70001),
            vec![
                notify.clone(),
                sql(format!(
                    "SELECT fedis.edit_status({},sha256('70000'),'@user70003')",
                    posts[15]
                )),
            ],
        ),
        // The job that empties home finishes before the batch adds anything.
        (
            "a deletion overtakes a batch",
            job("home", posts[10])
                + &format!("DELETE FROM fedis.home_entries WHERE post_id={}", posts[10]),
            shared(70001),
            vec![home.clone(), delete(70000, posts[10]), home.clone()],
        ),
        // The search record needs the author after the like is gone.
        (
            "another server takes back a like",
            receive(like.clone()) + ";",
            format!(
                "SELECT pg_advisory_xact_lock(hashtextextended('{}',77))",
                posts[11]
            ),
            vec![
                sql(receive(
                    serde_json::json!({"id":format!("{SAM}#ul1"),"actor":SAM,
                    "type":"Undo","object":like}),
                )),
                Side::Job("favourite"),
            ],
        ),
        // Batches hold the author and wait for the person who reacts. Whoever
        // reacts has to wait for the author before anything else.
        (
            "liking during a batch",
            job("home", busy),
            shared(70001),
            vec![
                home.clone(),
                sql(format!(
                    "SELECT fedis.change_interaction(sha256('70001'),{newest},'favourite',true)"
                )),
            ],
        ),
        (
            "taking back a like during a batch",
            job("home", busy)
                + &format!(
                    "INSERT INTO fedis.interactions(account_id,post_id,kind)
                VALUES(70001,{newest},'favourite') ON CONFLICT DO NOTHING;"
                ),
            shared(70001),
            vec![
                home.clone(),
                sql(format!(
                    "SELECT fedis.change_interaction(sha256('70001'),{newest},'favourite',false)"
                )),
            ],
        ),
        (
            "boosting during a batch",
            job("home", busy),
            shared(70001),
            vec![home.clone(), sql(boost(70001, newest, true))],
        ),
        (
            "taking back a boost during a batch",
            job("home", busy),
            shared(70001),
            vec![home.clone(), sql(boost(70001, newest, false))],
        ),
        (
            "voting during a batch",
            job("home", busy),
            shared(70003),
            vec![
                home.clone(),
                sql("SELECT fedis.vote(sha256('70003'),
                    (SELECT id FROM public.open_poll),'{0}') IS NOT NULL"
                    .into()),
            ],
        ),
    ] {
        sqlx::raw_sql(AssertSqlSafe(format!("DELETE FROM fedis.jobs; {before}")))
            .execute(&mut admin)
            .await?;
        let (free, results) = cross(&cluster, &pool, &gate, sides).await?;
        // Only these may wait, as long as they hold nothing.
        let waits = name.ends_with("during a batch");
        if free == waits || !results.iter().all(|r| matches!(r, Ok(true))) {
            failures.push(format!("{name}: finished early {free}, {results:?}"));
            continue;
        }
        drain(&pool).await?;
        let left = leftovers(&mut admin).await?;
        if !left.is_empty() {
            failures.push(format!("{name}: left {left:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// Somebody else keeps a profile for too long. The log names no person.
#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn named_cause() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = setup(2).await?;
    let mut tx = sqlx::Connection::begin(&mut admin).await?;
    sqlx::query("SELECT FROM fedis.accounts WHERE id=70001 FOR UPDATE")
        .execute(&mut *tx)
        .await?;
    let error = relate(70000, 70001, "follow").run(pool).await.unwrap_err();
    assert_eq!(
        crate::database::cause(Some(&error)),
        "PostgreSQL error 55P03"
    );
    assert_eq!(crate::database::cause(None), "out of time");
    Ok(())
}

/// The same choices on every run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize % n
    }
}

/// Six local people and two remote ones follow, accept, reject, block and
/// leave each other, write, like, boost, quote and delete, while four workers
/// fill home and write the alerts.
#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn everything_at_once() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = setup(5).await?;
    let peers = peers(&mut admin, &["sam", "eve"]).await?;
    // Let PostgreSQL name both sides instead of a side running out of time.
    for setting in [
        "ALTER SYSTEM SET deadlock_timeout='100ms'",
        "SELECT pg_reload_conf()",
    ] {
        sqlx::raw_sql(setting).execute(&mut admin).await?;
    }
    sqlx::raw_sql(
        "UPDATE fedis.accounts SET locked=id%2=0 WHERE kind='local';
         CREATE FUNCTION public.mine(author bigint, dice integer) RETURNS bigint
         LANGUAGE sql SECURITY DEFINER AS $$ SELECT id FROM (SELECT id FROM fedis.posts
            WHERE ($1=0 OR author_id=$1) AND deleted_at IS NULL AND boost_of_id IS NULL
            ORDER BY id DESC LIMIT 4) recent ORDER BY id OFFSET dice LIMIT 1 $$;",
    )
    .execute(&mut admin)
    .await?;
    let everybody: Vec<i64> = (70000..70006).chain(peers).collect();
    let (done, acting) = tokio::sync::watch::channel(());
    let mut sides = tokio::task::JoinSet::new();
    for actor in 70000..70006 {
        for part in 0..2 {
            let (pool, done, everybody) = (pool.clone(), done.clone(), everybody.clone());
            sides.spawn(async move {
                let mut dice = Dice((actor * 2 + part) as u64);
                for _ in 0..60 {
                    let peer = everybody[dice.below(everybody.len())];
                    if part == 0 {
                        if peer != actor && dice.below(6) == 0 {
                            let muted = dice.below(2) == 0;
                            Side::Sql(format!(
                                "SELECT fedis.mute_person(sha256('{actor}'),{peer},{muted},false,1) IS NOT NULL"
                            ))
                            .run(pool.clone())
                            .await?;
                        } else if peer != actor {
                            let op = [
                                "follow",
                                "follow",
                                "follow",
                                "authorize",
                                "authorize",
                                "reject",
                                "unfollow",
                                "remove_from_followers",
                                "block",
                                "unblock",
                                "unblock",
                            ][dice.below(11)];
                            relate(actor, peer, op).run(pool.clone()).await?;
                        }
                        continue;
                    }
                    let me = format!("sha256('{actor}')");
                    let any = format!("public.mine(0,{})", dice.below(4));
                    let own = format!("public.mine({actor},{})", dice.below(4));
                    let call = match dice.below(11) {
                        0..3 => format!(
                            "fedis.publish({me},NULL,'text','',false,NULL,'{}','{{}}')",
                            ["public", "unlisted", "followers"][dice.below(3)]
                        ),
                        3 => format!("fedis.rebuild_home({me})"),
                        4 => format!("fedis.change_interaction({me},{any},'favourite',true)"),
                        5 => format!("fedis.change_interaction({me},{any},'favourite',false)"),
                        6 => format!("fedis.change_boost({me},{any},true)"),
                        7 => format!("fedis.change_boost({me},{any},false)"),
                        8 => format!("fedis.mute_thread({me},{any},{})", dice.below(2) == 0),
                        _ => format!("(SELECT count(*) FROM fedis.delete_status({own},{me}))"),
                    };
                    let call = format!("SELECT {call} IS NOT NULL");
                    Side::Sql(call).run(pool.clone()).await?;
                }
                drop(done);
                Ok::<_, sqlx::Error>(())
            });
        }
    }
    for name in ["sam", "eve"] {
        let (pool, done) = (pool.clone(), done.clone());
        sides.spawn(async move {
            let uri = format!("https://peer.test/users/{name}");
            let mut dice = Dice(name.len() as u64 + u64::from(name.as_bytes()[0]));
            for n in 0..60 {
                let follow = serde_json::json!({"id":format!("{uri}#f{n}"),"actor":uri,"type":"Follow",
                    "object":format!("https://one.test/users/user{}", 70000 + dice.below(6))});
                Side::Sql(receive(follow.clone())).run(pool.clone()).await?;
                if dice.below(3) > 0 {
                    let undo = serde_json::json!({"id":format!("{uri}#u{n}"),"actor":uri,
                        "type":"Undo","object":follow});
                    Side::Sql(receive(undo)).run(pool.clone()).await?;
                }
            }
            drop(done);
            Ok(())
        });
    }
    drop(done);
    for worker in 0..4 {
        let (pool, acting) = (pool.clone(), acting.clone());
        sides.spawn(async move {
            for turn in worker * 2.. {
                let last = acting.has_changed().is_err();
                let kind = KINDS[turn % KINDS.len()];
                for job in claim(&pool, "one.test", kind, 1).await? {
                    // Deleting the post meanwhile takes the job away.
                    work(&pool, job, kind).await?;
                }
                if last {
                    break;
                }
            }
            Ok(())
        });
    }
    while let Some(side) = sides.join_next().await {
        side.unwrap()?;
    }
    drain(&pool).await?;
    assert_eq!(leftovers(&mut admin).await?, [""; 0]);
    crate::support::check_counts(&mut admin).await;
    // Every relationship still has its alert, its number and one answer to the
    // other server.
    let wrong: Vec<String> = sqlx::query_scalar(
        "SELECT 'no alert for '||f::text FROM fedis.local_follows f
            WHERE EXISTS (SELECT FROM fedis.accounts WHERE id=f.followed AND kind='local')
            AND NOT EXISTS (SELECT FROM fedis.local_blocks
                WHERE (blocker,blocked) IN ((follower,followed),(followed,follower)))
            AND f.notification_event>(SELECT min(source_event_id) FROM fedis.notifications WHERE kind='follow')
            AND NOT EXISTS (SELECT FROM fedis.notifications n WHERE n.recipient_id=f.followed
                AND n.source_event_id=f.notification_event AND n.kind IN ('follow','follow_request'))
         UNION ALL
         SELECT 'both '||f::text FROM fedis.local_follows f JOIN fedis.local_blocks b
            ON (blocker,blocked) IN ((follower,followed),(followed,follower))
         UNION ALL
         SELECT 'numbers of '||follower FROM fedis.incoming_follows GROUP BY follower,followed
            HAVING max(generation)<>count(*)
         UNION ALL
         SELECT 'answers to '||i.uri FROM fedis.incoming_follows i
            LEFT JOIN fedis.deliveries d ON d.reply=i.id
            GROUP BY i.id HAVING count(d.id) FILTER (WHERE NOT removal)<>(i.response IS NOT NULL)::integer
                OR count(d.id) FILTER (WHERE removal)>(i.response->>'type'='Accept')::integer",
    )
    .fetch_all(&mut admin)
    .await?;
    assert!(wrong.is_empty(), "{wrong:?}");
    Ok(())
}
