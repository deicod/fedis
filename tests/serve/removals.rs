//! Staff act on a single post: remove it, cover its media and take both back.
use super::{
    cases::staff,
    event_stream::{line, open},
    mutes::{publish, remote, settle},
    relationships::{act, sql},
    status_http::{mutate, read, send},
    *,
};
use fedis::media::{Storage, Store};
use serde_json::{Value, json};
use std::{collections::BTreeMap, io::BufReader, os::unix::fs::PermissionsExt};

const JSON: &str = "application/json";
const ALICE: u8 = 1;
const BOB: u8 = 2;
const CAROL_READS: u8 = 3;
/// The staff bearers: Carol administers, Dora moderates only Alice's posts.
const CAROL: u8 = 11;
const DORA: u8 = 12;

fn action(post: &str, body: Value, key: u8) -> (u16, Value) {
    let path = format!("/api/v1/admin/statuses/{post}/action");
    act(&path, JSON, &body.to_string(), key)
}

/// Take a decision and return its ID.
fn decide(post: &str, body: Value, key: u8) -> String {
    let (code, answer) = action(post, body, key);
    assert_eq!(code, 200, "{answer}");
    assert_eq!(answer.as_object().unwrap().len(), 1);
    answer["id"].as_str().unwrap().to_owned()
}

async fn number(db: &mut sqlx::PgConnection, query: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(query.to_owned()))
        .fetch_one(db)
        .await
        .unwrap()
}

/// Status and body of a GET
fn get(path: &str, key: u8) -> (u16, String) {
    let answer = request_with_body(
        "GET",
        path,
        JSON,
        "",
        &format!("Authorization: Bearer {key:064x}\r\n"),
    );
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    (head[9..12].parse().unwrap(), body.to_owned())
}

/// What everybody reads at these addresses. Home may still be filling up.
fn views(paths: &[String]) -> BTreeMap<(String, u8), (u16, String)> {
    let read = |path: &str, key: u8| {
        for _ in 0..500 {
            let answer = get(path, key);
            if answer.0 != 206 {
                return answer;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("{path} stays incomplete");
    };
    std::thread::scope(|scope| {
        let readers: Vec<_> = paths
            .chunks(paths.len().div_ceil(6))
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .flat_map(|path| {
                            [ALICE, BOB, CAROL_READS]
                                .map(|key| ((path.clone(), key), read(path, key)))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        readers
            .into_iter()
            .flat_map(|r| r.join().unwrap())
            .collect()
    })
}

/// The next event of this kind on a stream
fn event(stream: &mut BufReader<TcpStream>, kind: &str) -> String {
    loop {
        if line(stream) == format!("event: {kind}") {
            return line(stream).strip_prefix("data: ").unwrap().to_owned();
        }
    }
}

async fn file(db: &mut sqlx::PgConnection, store: &Store, account: i64) -> String {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO fedis.media(account_id,uploader,kind,state)
         SELECT account_id,id,'image','ready' FROM fedis.account_memberships
         WHERE account_id=$1 RETURNING id",
    )
    .bind(account)
    .fetch_one(&mut *db)
    .await
    .unwrap();
    for variant in ["full", "preview"] {
        let text = format!("{variant} {id}");
        let file = store.write(Storage::Durable, text.as_bytes(), 20).unwrap();
        sqlx::query(
            "INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type)
             VALUES($1,$2,1,$3,$4,'image/png')",
        )
        .bind(file.key.as_str())
        .bind(id)
        .bind(variant)
        .bind(text.len() as i64)
        .execute(&mut *db)
        .await
        .unwrap();
    }
    id.to_string()
}

/// The fixture with files and with Bob as a follower of Alice
async fn desk() -> (
    Cluster,
    Server,
    sqlx::PgConnection,
    [i64; 4],
    [i64; 2],
    Store,
    tempfile::TempDir,
) {
    let (cluster, server, mut db, people, peers) =
        staff(|[alice, _]| vec![("moderate_post", alice)]).await;
    // A job of a server that ends in the middle of it stays reserved for a minute.
    settle(&mut db).await;
    drop(server);
    let root = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let store = Store::open(root.path()).unwrap();
    let server = wait_for_server(configured(
        &cluster.address(5432),
        "one.test",
        "serve",
        &[("FEDIS_MEDIA_ROOT", root.path().to_str().unwrap())],
    ));
    let [alice, bob, ..] = people;
    sql(
        &mut db,
        &format!(
            "UPDATE fedis.accounts SET indexable=true,locked=false WHERE id={alice};
             INSERT INTO fedis.local_follows(follower,followed,active) VALUES({bob},{alice},true)"
        ),
    )
    .await;
    (cluster, server, db, people, peers, store, root)
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn removed_pictures_come_back() {
    come_back(true).await;
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn removed_polls_come_back() {
    come_back(false).await;
}

async fn come_back(files: bool) {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, ..], _, store, _root) = desk().await;
    let [first, second] = [
        file(&mut db, &store, alice).await,
        file(&mut db, &store, alice).await,
    ];

    // Carol does not follow Alice, so a mention waits in a request.
    let policy = request_with_body(
        "PUT",
        "/api/v2/notifications/policy",
        JSON,
        r#"{"for_not_following":"filter"}"#,
        &format!("Authorization: Bearer {CAROL_READS:064x}\r\n"),
    );
    assert!(policy.starts_with("HTTP/1.1 200 "), "{policy}");

    // One post with files, two revisions, a tag, a mention and every kind of
    // answer. The other one with a poll that Bob has voted in.
    let parent = publish(CAROL_READS, "parent", "");
    let pictures = publish(
        ALICE,
        "#zebra for @bob and @carol first",
        &format!(
            "&in_reply_to_id={parent}&media_ids[]={first}&media_ids[]={second}&quote_approval_policy=public"
        ),
    );
    mutate(
        "PUT",
        &pictures,
        ALICE,
        &json!({"status":"#zebra for @bob and @carol second","media_ids":[second]}).to_string(),
        &[200],
    );
    let answer = post_with_headers(
        "/api/v1/statuses",
        JSON,
        &json!({"status":"zebra poll","visibility":"public","poll":{"options":["yes","no"],"expires_in":3600}})
            .to_string(),
        &format!("Authorization: Bearer {ALICE:064x}\r\nIdempotency-Key: zebra poll\r\n"),
    );
    let answer: Value = serde_json::from_str(answer.split_once("\r\n\r\n").unwrap().1).unwrap();
    let poll = answer["id"].as_str().unwrap().to_owned();
    let ballot = read(&poll, BOB, 200)["poll"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let vote = format!("/api/v1/polls/{ballot}/votes");
    assert_eq!(act(&vote, JSON, r#"{"choices":[1]}"#, BOB).0, 200);
    for post in [&pictures, &poll] {
        for op in ["reblog", "favourite", "bookmark"] {
            mutate("POST", &format!("{post}/{op}"), BOB, "", &[200]);
        }
        publish(CAROL_READS, "an answer", &format!("&in_reply_to_id={post}"));
    }
    let quoting = publish(
        CAROL_READS,
        "look",
        &format!("&quoted_status_id={pictures}"),
    );
    let own = publish(ALICE, "stays", "");
    settle(&mut db).await;

    {
        let post = if files { &pictures } else { &poll };
        let text = if post == &poll {
            "zebra poll"
        } else {
            "second"
        };
        // These name the post itself and end with it.
        let gone: Vec<_> = ["", "/history", "/context"]
            .iter()
            .map(|part| format!("/api/v1/statuses/{post}{part}"))
            .chain(if post == &poll {
                vec![format!("/api/v1/polls/{ballot}")]
            } else {
                vec![
                    format!("/media/{first}/1/full"),
                    format!("/media/{second}/1/full"),
                    format!("/media/{second}/1/preview"),
                ]
            })
            .collect();
        // These go on without it. Check the moderation warning separately.
        let rest: Vec<_> = [
            format!("/api/v1/statuses/{parent}/context"),
            format!("/api/v1/accounts/{alice}/statuses?limit=40"),
            format!("/api/v1/accounts/{alice}/statuses?only_media=true"),
            format!("/api/v1/accounts/{bob}/statuses"),
        ]
        .into_iter()
        .chain(
            [
                "/api/v1/timelines/home?limit=40",
                "/api/v1/timelines/public?limit=40",
                "/api/v1/timelines/tag/zebra",
                "/api/v2/search?q=zebra&type=statuses",
                "/api/v1/notifications?limit=40&exclude_types[]=moderation_warning",
                "/api/v2/notifications?limit=40&exclude_types[]=moderation_warning",
                "/api/v2/notifications/policy",
                "/api/v1/notifications/requests",
                "/api/v1/favourites",
                "/api/v1/bookmarks",
            ]
            .map(str::to_owned),
        )
        .collect();
        let extra = [
            format!("/api/v1/statuses/{quoting}"),
            format!("/api/v1/accounts/{alice}"),
            "/api/v1/notifications/unread_count?exclude_types[]=moderation_warning".to_owned(),
        ];
        let all: Vec<_> = gone.iter().chain(&rest).chain(&extra).cloned().collect();
        let before = views(&all);
        for path in &gone {
            assert_eq!(before[&(path.clone(), BOB)].0, 200, "{path}");
        }

        for round in 0..2 {
            let mut home = open("user", BOB);
            let mut own_stream = open("user", ALICE);
            let decision = decide(post, json!({"type":"delete","text":"private"}), DORA);
            // Right away, before any worker had to do something.
            let now = views(&all);
            for ((path, key), (code, body)) in &now {
                if gone.contains(path) {
                    assert_eq!(*code, 404, "{path} {key}");
                    continue;
                }
                assert_eq!(*code, 200, "{path} {key}");
                assert!(!body.contains(text), "{path}: {body}");
                if rest.contains(path) {
                    assert!(
                        !body.contains(&format!("\"id\":\"{post}\"")),
                        "{path}: {body}"
                    );
                }
            }
            for stream in [&mut home, &mut own_stream] {
                assert_eq!(&event(stream, "delete"), post);
            }
            let counts = |views: &BTreeMap<_, (u16, String)>| {
                let page = &views[&(format!("/api/v1/accounts/{alice}"), BOB)].1;
                serde_json::from_str::<Value>(page).unwrap()["statuses_count"]
                    .as_i64()
                    .unwrap()
            };
            assert_eq!(counts(&now), counts(&before) - 1);

            if files {
                // One request waits, and the policy counts it.
                let waiting = |views: &BTreeMap<(String, u8), (u16, String)>| {
                    let of = |path: &str| -> Value {
                        serde_json::from_str(&views[&(path.to_owned(), CAROL_READS)].1).unwrap()
                    };
                    let policy = of("/api/v2/notifications/policy");
                    (
                        of("/api/v1/notifications/requests")
                            .as_array()
                            .unwrap()
                            .len(),
                        policy["summary"]["pending_requests_count"]
                            .as_i64()
                            .unwrap(),
                        policy["summary"]["pending_notifications_count"]
                            .as_i64()
                            .unwrap(),
                    )
                };
                assert_eq!((waiting(&before), waiting(&now)), ((1, 1, 1), (0, 0, 0)));
            }

            // The author gets nowhere, and neither does a second decision.
            for (method, path) in [("GET", ""), ("GET", "/source"), ("GET", "/history")] {
                mutate(method, &format!("{post}{path}"), ALICE, "", &[404]);
            }
            mutate("PUT", post, ALICE, "status=again", &[404]);
            mutate("DELETE", post, ALICE, "", &[404]);
            let reverse = json!({"type":"reverse","decision_id":decision});
            assert_eq!(action(post, reverse.clone(), ALICE).0, 403);
            for body in [
                json!({"type":"delete"}),
                json!({"type":"mark_as_sensitive"}),
            ] {
                assert_eq!(action(post, body, CAROL).0, 404);
            }
            let retry = post_with_headers(
                "/api/v1/statuses",
                "application/x-www-form-urlencoded",
                "status=again&visibility=public",
                &format!(
                    "Authorization: Bearer {ALICE:064x}\r\nIdempotency-Key: {}\r\n",
                    if post == &poll {
                        "zebra poll"
                    } else {
                        "#zebra for @bob and @carol first"
                    }
                ),
            );
            assert!(retry.starts_with("HTTP/1.1 403 "), "{retry}");

            // Workers and cleanup leave the way back open.
            if round == 1 {
                // Some of them had started before the removal.
                sql(
                    &mut db,
                    "SELECT fedis.enqueue(kind,e.id) FROM fedis.post_events e JOIN fedis.posts p ON p.id=e.post_id
                     CROSS JOIN (VALUES ('home'),('notifications')) jobs(kind) WHERE e.version<p.version",
                )
                .await;
                settle(&mut db).await;
                sql(
                    &mut db,
                    "SELECT fedis.retire_media(); SELECT fedis.expire_removed_posts()",
                )
                .await;
            }
            assert_eq!(action(&own, reverse.clone(), CAROL).0, 404);
            assert_eq!(decide(post, reverse.clone(), CAROL), decision);
            assert_eq!(action(post, reverse, CAROL).0, 404);
            assert_eq!(views(&all), before, "round {round}");
            settle(&mut db).await;
            assert_eq!(views(&all), before, "round {round}");
            let warnings = |key| {
                let (code, body) = get("/api/v1/notifications?types[]=moderation_warning", key);
                assert_eq!(code, 200);
                serde_json::from_str::<Vec<Value>>(&body).unwrap()
            };
            let own = warnings(ALICE);
            assert_eq!(own.len(), round + 1);
            let latest = &own[0]["moderation_warning"];
            assert_eq!(latest["id"], decision);
            assert_eq!(latest["action"], "delete_statuses");
            assert_eq!(latest["status_ids"], json!([post]));
            assert_eq!(latest["text"], "");
            assert!(warnings(BOB).is_empty());
            assert!(warnings(CAROL_READS).is_empty());
            let back: Value = serde_json::from_str(&event(&mut home, "status.update")).unwrap();
            assert_eq!(&back["id"], post);
        }
        assert_eq!(
            number(&mut db, "SELECT count(*) FROM fedis.removed_posts").await,
            0
        );
    }

    // The author can go on as before and also end the post for good.
    let edited = mutate(
        "PUT",
        &pictures,
        ALICE,
        &json!({"status":"third","media_ids":[second]}).to_string(),
        &[200],
    );
    assert_eq!(edited["media_attachments"].as_array().unwrap().len(), 1);
    let history: Value =
        serde_json::from_str(&get(&format!("/api/v1/statuses/{pictures}/history"), BOB).1).unwrap();
    let texts: Vec<_> = history
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["content"].as_str().unwrap().contains("third"))
        .collect();
    assert_eq!(texts, [false, false, true]);
    mutate("DELETE", &pictures, ALICE, "", &[200]);
    assert_eq!(action(&pictures, json!({"type":"delete"}), CAROL).0, 404);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn covered_media() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, ..], [sam, _], store, _root) = desk().await;
    let picture = file(&mut db, &store, alice).await;
    let post = publish(ALICE, "zebra", &format!("&media_ids[]={picture}"));
    let edit = |text: &str, sensitive: bool| {
        let body = json!({"status":text,"sensitive":sensitive,"media_ids":[picture]});
        mutate("PUT", &post, ALICE, &body.to_string(), &[200])
    };
    edit("zebra two", false);
    let sensitive = |id: &str| read(id, BOB, 200)["sensitive"].as_bool().unwrap();
    let history = || {
        let page = get(&format!("/api/v1/statuses/{post}/history"), BOB).1;
        serde_json::from_str::<Vec<Value>>(&page)
            .unwrap()
            .iter()
            .map(|r| r["sensitive"].as_bool().unwrap())
            .collect::<Vec<_>>()
    };
    let found = || {
        get("/api/v2/search?q=zebra+is:sensitive&type=statuses", BOB)
            .1
            .contains(&post)
    };
    assert!(!sensitive(&post) && !found());

    // The event of the edit would look the same as the one of the cover.
    let waiting = "SELECT count(*) FROM fedis.live_changes WHERE batch_position IS NULL";
    while number(&mut db, waiting).await > 0 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut home = open("user", BOB);
    let cover = json!({"type":"mark_as_sensitive"});
    let one = decide(&post, cover.clone(), DORA);
    assert!(sensitive(&post) && found());
    assert_eq!(history(), [false, true]);
    let live: Value = serde_json::from_str(&event(&mut home, "status.update")).unwrap();
    assert_eq!(
        (&live["id"], &live["sensitive"]),
        (&json!(post), &json!(true))
    );
    // It holds for later revisions, and a second decision is a separate one.
    assert_eq!(edit("zebra three", false)["sensitive"], true);
    let two = decide(&post, cover.clone(), CAROL);
    let lift = |decision: &str| {
        decide(
            &post,
            json!({"type":"reverse","decision_id":decision}),
            DORA,
        )
    };
    lift(&one);
    let again = json!({"type":"reverse","decision_id":one});
    assert_eq!(action(&post, again, DORA).0, 404);
    assert!(sensitive(&post));
    lift(&two);
    assert!(!sensitive(&post) && !found());
    assert_eq!(history(), [false, false, false]);
    // The author's own marking stays.
    edit("zebra four", true);
    lift(&decide(&post, cover.clone(), DORA));
    assert!(sensitive(&post));
    // It outlives a removal that is taken back.
    edit("zebra five", false);
    decide(&post, cover.clone(), DORA);
    lift(&decide(&post, json!({"type":"delete"}), DORA));
    assert!(sensitive(&post));

    // A post from elsewhere works the same and needs a grant of its own.
    let theirs = remote(&mut db, sam, "photo", &[]).await;
    sql(
        &mut db,
        &format!(
            "INSERT INTO fedis.remote_documents VALUES({theirs},1,
             '[{{\"url\":\"https://peer.test/a.png\",\"mediaType\":\"image/png\"}}]')"
        ),
    )
    .await;
    assert_eq!(action(&theirs, cover.clone(), DORA).0, 404);
    assert!(!sensitive(&theirs));
    decide(&theirs, cover, CAROL);
    assert!(sensitive(&theirs));
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn decisions_about_posts() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, ..], [sam, _], store, _root) = desk().await;
    let picture = file(&mut db, &store, alice).await;
    let post = publish(ALICE, "contested", &format!("&media_ids[]={picture}"));
    let other = publish(BOB, "innocent", "");
    let boost = mutate("POST", &format!("{post}/reblog"), BOB, "", &[200]);
    let case = |target: i64| {
        let body = json!({"account_id":target.to_string(),"comment":"secret","category":"spam"});
        let (code, answer) = act("/api/v1/reports", JSON, &body.to_string(), CAROL_READS);
        assert_eq!(code, 200, "{answer}");
        answer["id"].as_str().unwrap().to_owned()
    };
    let [about_alice, about_bob] = [case(alice), case(bob)];
    settle(&mut db).await;

    for (body, code) in [
        (json!({"type":"none"}), 422),
        (json!({"type":"suspend"}), 422),
        (json!({"type":"reverse"}), 422),
        (json!({"type":"delete","decision_id":"1"}), 422),
        (json!({"type":"delete","user_id":"1"}), 422),
        (json!({"type":"delete","extra":true}), 422),
        (json!({"type":"delete","text":"x".repeat(1001)}), 422),
        (json!({"type":"delete","report_id":about_bob}), 404),
        (json!({"type":"reverse","decision_id":"999999"}), 404),
    ] {
        assert_eq!(action(&post, body.clone(), CAROL).0, code, "{body}");
    }
    let remove = json!({"type":"delete"});
    for (target, key, code) in [
        (post.as_str(), ALICE, 403),
        (&other, DORA, 404),
        (boost["id"].as_str().unwrap(), CAROL, 404),
        ("70000", CAROL, 404),
        ("x", CAROL, 404),
    ] {
        assert_eq!(action(target, remove.clone(), key).0, code, "{target}");
    }

    // Without its audit event nothing changes.
    let state = "SELECT (SELECT count(*) FROM fedis.post_decisions)+(SELECT count(*) FROM fedis.removed_posts)
        +(SELECT count(*) FROM fedis.outbound_deletes)+(SELECT count(*) FROM fedis.appeals)
        +(SELECT count(*) FROM fedis.jobs)+(SELECT sum(version) FROM fedis.posts)::bigint";
    let before = (read(&post, BOB, 200), number(&mut db, state).await);
    sql(
        &mut db,
        "CREATE FUNCTION public.refuse() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE 'full'; END $$;
         CREATE TRIGGER refuse BEFORE INSERT ON fedis.audit_events FOR EACH ROW EXECUTE FUNCTION public.refuse()",
    )
    .await;
    for kind in ["delete", "mark_as_sensitive"] {
        assert_eq!(action(&post, json!({"type":kind}), CAROL).0, 503);
    }
    assert_eq!(
        (read(&post, BOB, 200), number(&mut db, state).await),
        before
    );
    sql(&mut db, "DROP TRIGGER refuse ON fedis.audit_events").await;

    // Alice's owner can answer through the appeal inbox.
    sql(
        &mut db,
        "INSERT INTO fedis.appeal_keys SELECT id,sha256('proof'),now()+interval '1 day'
         FROM fedis.users WHERE email='alice@one.test'",
    )
    .await;
    let appeal = |body: Value| {
        let answer = post_with_headers("/appeals", JSON, &body.to_string(), "");
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        (head[9..12].parse::<u16>().unwrap(), body.to_owned())
    };
    let submit =
        |id: &str| appeal(json!({"action":"submit","proof":"proof","id":id,"message":"please"})).0;
    let review = |id: &str, op: &str| {
        let path = format!("/api/v1/admin/appeals/{id}");
        act(&path, JSON, &json!({"action":op}).to_string(), CAROL)
    };
    let body = json!({"type":"delete","report_id":about_alice,"text":"private note"});
    let removal = decide(&post, body, DORA);
    let inbox = appeal(json!({"action":"inbox","proof":"proof"})).1;
    for hidden in ["contested", "private note", "secret"] {
        assert!(!inbox.contains(hidden));
    }
    let notice = &serde_json::from_str::<Value>(&inbox).unwrap()[0];
    assert_eq!(
        json!([
            notice["id"],
            notice["action"],
            notice["reason"],
            notice["status_id"],
            notice["copies_deleted"]
        ]),
        json!([removal, "delete", "spam", post, true])
    );
    let event: (String, i64) = sqlx::query_as(
        "SELECT new_state->>'post',case_id FROM fedis.audit_events WHERE action='post_action'",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    assert_eq!(event.0, post);
    assert_eq!(event.1.to_string(), about_alice);

    // An open appeal keeps the post beyond the period. Its approval brings the
    // post back once, whoever tries again.
    assert_eq!(submit(&removal), 204);
    let due = format!("UPDATE fedis.appeals SET deadline=now() WHERE post_id={post}");
    sql(
        &mut db,
        &format!("{due}; SELECT fedis.expire_removed_posts()"),
    )
    .await;
    assert_eq!(review(&removal, "read_appeal").1["status_id"], json!(post));
    read(&post, BOB, 404);
    assert_eq!(review(&removal, "approve").1["approved"], true);
    assert_eq!(read(&post, BOB, 200), before.0);
    assert_eq!(review(&removal, "approve").0, 404);
    let reverse = json!({"type":"reverse","decision_id":removal});
    assert_eq!(action(&post, reverse, CAROL).0, 404);

    // Whoever could read a post with a limited audience can do so again.
    for (more, readers) in [
        (format!("direct&recipient_ids[]={bob}"), [200, 404]),
        ("private".to_owned(), [200, 404]),
    ] {
        let quiet = send(
            "/api/v1/statuses",
            ALICE,
            &format!("status=quiet&visibility={more}"),
            &more,
        );
        let quiet = quiet["id"].as_str().unwrap();
        for expected in [[404, 404], readers] {
            if expected == [404, 404] {
                decide(quiet, remove.clone(), DORA);
            } else {
                let last = number(&mut db, "SELECT max(id) FROM fedis.post_decisions").await;
                let reverse = json!({"type":"reverse","decision_id":last.to_string()});
                decide(quiet, reverse, DORA);
            }
            for (key, code) in [BOB, CAROL_READS].into_iter().zip(expected) {
                read(quiet, key, code);
            }
        }
    }

    // Once the period is over the content and its files are gone for good.
    let last = decide(&post, remove.clone(), CAROL);
    assert_eq!(submit(&last), 204);
    assert_eq!(review(&last, "reject").1["approved"], false);
    settle(&mut db).await;
    assert_eq!(
        number(&mut db, "SELECT count(*) FROM fedis.removed_posts").await,
        1
    );
    assert_eq!(
        number(&mut db, "SELECT count(*) FROM fedis.media_files").await,
        2
    );
    sql(&mut db, &due).await;
    let start = Instant::now();
    while number(
        &mut db,
        "SELECT (SELECT count(*) FROM fedis.removed_posts)
         +(SELECT count(*) FROM fedis.home_entries e JOIN fedis.posts p ON p.id=e.post_id WHERE p.deleted_at IS NOT NULL)",
    )
    .await
        > 0
    {
        assert!(start.elapsed() < Duration::from_secs(20));
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    sql(&mut db, "SELECT fedis.retire_media()").await;
    let files = "SELECT count(*) FROM fedis.media_files";
    assert_eq!(number(&mut db, files).await, 0);
    assert!(submit(&last) == 404 && review(&last, "approve").0 == 404);
    let reverse = json!({"type":"reverse","decision_id":last});
    assert_eq!(action(&post, reverse, CAROL).0, 404);

    // A post from elsewhere leaves without a copy, a Delete or a way back.
    let sent = "SELECT count(*) FROM fedis.outbound_deletes";
    let deletes = number(&mut db, sent).await;
    let theirs = remote(&mut db, sam, "photo", &["https://one.test/users/alice"]).await;
    settle(&mut db).await;
    let removal = decide(&theirs, remove, CAROL);
    settle(&mut db).await;
    read(&theirs, ALICE, 404);
    assert_eq!(number(&mut db, sent).await, deletes);
    let left = format!(
        "SELECT (SELECT count(*) FROM fedis.removed_posts)+(SELECT count(*) FROM fedis.appeals WHERE post_id={theirs})
         +(SELECT count(*) FROM fedis.home_entries WHERE post_id={theirs})
         +(SELECT count(*) FROM fedis.notifications WHERE post_id={theirs})
         +(SELECT count(*) FROM fedis.posts WHERE id={theirs} AND content_html IS NOT NULL)"
    );
    assert_eq!(number(&mut db, &left).await, 0);
    let reverse = json!({"type":"reverse","decision_id":removal});
    assert_eq!(action(&theirs, reverse, CAROL).0, 404);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn removals_in_a_race() {
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut db, _, _, _store, _root) = desk().await;
    let mut held = <sqlx::PgConnection as sqlx::Connection>::connect_with(&cluster.primary())
        .await
        .unwrap();
    let key = |key: u8| format!("sha256(convert_to('{key:064x}','UTF8'))");
    let remove = |post: &str| {
        format!(
            "SELECT fedis.post_action({},{post},'delete',NULL,'',NULL)",
            key(CAROL)
        )
    };
    // What HTTP answers while the other side still holds its transaction.
    let mut during = async |first: String, second: &(dyn Fn() -> u16 + Sync)| {
        let mut tx = sqlx::Connection::begin(&mut held).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(first))
            .execute(&mut *tx)
            .await
            .unwrap();
        std::thread::scope(|scope| {
            let waiting = scope.spawn(second);
            std::thread::sleep(Duration::from_millis(200));
            assert!(!waiting.is_finished());
            tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current()
                    .block_on(tx.commit())
                    .unwrap();
            });
            waiting.join().unwrap()
        })
    };
    let call = |method: &str, post: &str, body: &str| {
        let answer = request_with_body(
            method,
            &format!("/api/v1/statuses/{post}"),
            "application/x-www-form-urlencoded",
            body,
            &format!("Authorization: Bearer {ALICE:064x}\r\n"),
        );
        answer[9..12].parse::<u16>().unwrap()
    };
    let decision = "SELECT count(*) FROM fedis.post_decisions WHERE post_id=";

    // The removal comes first.
    for second in ["edit", "delete", "retry"] {
        let post = publish(ALICE, second, "");
        let code = during(remove(&post), &|| match second {
            "edit" => call("PUT", &post, "status=changed"),
            "delete" => call("DELETE", &post, ""),
            _ => action(&post, json!({"type":"delete"}), CAROL).0,
        })
        .await;
        assert_eq!(code, 404, "{second}");
        assert_eq!(number(&mut db, &format!("{decision}{post}")).await, 1);
        let deletes = format!(
            "SELECT count(*) FROM fedis.outbound_deletes d JOIN fedis.post_events e ON e.id=d.event WHERE e.post_id={post}"
        );
        assert_eq!(number(&mut db, &deletes).await, 1);
    }

    // The author comes first.
    let act_on = |post: &str| action(post, json!({"type":"delete"}), CAROL).0;
    let post = publish(ALICE, "own deletion", "");
    let delete = format!("SELECT * FROM fedis.delete_status({post},{})", key(ALICE));
    assert_eq!(during(delete, &|| act_on(&post)).await, 404);
    assert_eq!(number(&mut db, &format!("{decision}{post}")).await, 0);
    let post = publish(ALICE, "before", "");
    let edit = format!("SELECT fedis.edit_status({post},{},'after')", key(ALICE));
    assert_eq!(during(edit, &|| act_on(&post)).await, 200);
    let id = number(
        &mut db,
        &format!("SELECT id FROM fedis.post_decisions WHERE post_id={post}"),
    )
    .await;
    // Two people take the same decision back.
    let lift = format!(
        "SELECT fedis.post_action({},{post},'reverse',NULL,'',{id})",
        key(CAROL)
    );
    let again = json!({"type":"reverse","decision_id":id.to_string()});
    assert_eq!(
        during(lift, &|| action(&post, again.clone(), DORA).0).await,
        404
    );
    assert_eq!(read(&post, BOB, 200)["content"], "<p>after</p>");
    let history: Value =
        serde_json::from_str(&get(&format!("/api/v1/statuses/{post}/history"), BOB).1).unwrap();
    assert_eq!(history.as_array().unwrap().len(), 2);
}

/// A removal in the seconds after the publication loses nobody's alert.
#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn interrupted_alerts() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, _, carol, _], _, _store, _root) = desk().await;
    sql(&mut db, "UPDATE fedis.local_follows SET notify=true").await;
    defer_home(&mut db).await;
    let post = publish(ALICE, "news", "");
    // Carol asks for alerts too late.
    sql(
        &mut db,
        &format!("INSERT INTO fedis.local_follows(follower,followed,active,notify) VALUES({carol},{alice},true,true)"),
    )
    .await;
    for _ in 0..2 {
        let decision = decide(&post, json!({"type":"delete"}), DORA);
        decide(
            &post,
            json!({"type":"reverse","decision_id":decision}),
            DORA,
        );
    }
    sql(
        &mut db,
        "DROP TRIGGER defer_home ON fedis.jobs; UPDATE fedis.jobs SET run_at=now() WHERE kind IN ('home','notifications')",
    )
    .await;
    settle(&mut db).await;
    let alerts = |key: u8| {
        let page: Value =
            serde_json::from_str(&get("/api/v1/notifications?types[]=status", key).1).unwrap();
        page.as_array()
            .unwrap()
            .iter()
            .map(|n| json!([n["type"], n["status"]["id"]]))
            .collect::<Vec<_>>()
    };
    assert_eq!(alerts(BOB), [json!(["status", post])]);
    assert!(alerts(CAROL_READS).is_empty());
    let home =
        &views(&["/api/v1/timelines/home".to_owned()])[&("/api/v1/timelines/home".to_owned(), BOB)];
    assert!(home.1.contains(&post));
}

/// Alerts about a like, a boost or a quote wait with the removed post.
#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn parked_alerts() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, _, [sam, _], _store, _root) = desk().await;
    let post = publish(ALICE, "news", "&quote_approval_policy=public");
    settle(&mut db).await;
    sql(
        &mut db,
        "CREATE FUNCTION public.later() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN NEW.run_at := now()+interval '1 day'; RETURN NEW; END $$;
         CREATE TRIGGER later BEFORE INSERT ON fedis.jobs FOR EACH ROW
         WHEN (NEW.kind IN ('favourite','quote','remote_alert','notifications')) EXECUTE FUNCTION public.later()",
    )
    .await;
    mutate("POST", &format!("{post}/favourite"), BOB, "", &[200]);
    mutate("POST", &format!("{post}/reblog"), BOB, "", &[200]);
    let quote = publish(CAROL_READS, "look", &format!("&quoted_status_id={post}"));
    sql(
        &mut db,
        &format!(
            "INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,content_html,audience,boost_of_id)
             SELECT max(id)+1,{sam},'https://peer.test/boost','https://peer.test/boost',now(),now(),'','public',{post} FROM fedis.posts"
        ),
    )
    .await;
    let kinds = || {
        let page: Value = serde_json::from_str(
            &get(
                "/api/v1/notifications?types[]=favourite&types[]=reblog&types[]=quote",
                ALICE,
            )
            .1,
        )
        .unwrap();
        let mut kinds: Vec<_> = page
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["type"].as_str().unwrap().to_owned())
            .collect();
        kinds.sort();
        kinds
    };
    // This server has no federation, so its deliveries stay in the queue.
    let worked = async |db: &mut sqlx::PgConnection| {
        let start = Instant::now();
        while number(
            db,
            "SELECT count(*) FROM fedis.jobs WHERE kind IN ('favourite','quote','remote_alert','notifications')",
        )
        .await
            > 0
        {
            assert!(start.elapsed() < Duration::from_secs(15));
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    // Their jobs run while both posts of the quote are gone.
    let removed = [post.as_str(), &quote].map(|id| decide(id, json!({"type":"delete"}), CAROL));
    sql(
        &mut db,
        "DROP TRIGGER later ON fedis.jobs; UPDATE fedis.jobs SET run_at=now()
         WHERE kind IN ('favourite','quote','remote_alert','notifications')",
    )
    .await;
    worked(&mut db).await;
    assert!(kinds().is_empty());
    let restore = |id: &str, decision: &str| {
        decide(id, json!({"type":"reverse","decision_id":decision}), CAROL);
    };
    restore(&post, &removed[0]);
    worked(&mut db).await;
    assert_eq!(kinds(), ["favourite", "reblog", "reblog"]);
    restore(&quote, &removed[1]);
    worked(&mut db).await;
    assert_eq!(kinds(), ["favourite", "quote", "reblog", "reblog"]);
    assert_eq!(
        number(&mut db, "SELECT count(*) FROM fedis.parked_alerts").await,
        0
    );
}
