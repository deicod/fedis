//! Mutes of people and conversations: what they hide, from whom and until when
use super::{
    event_stream::{line, open},
    relationships::{act, link, names, scopes, sql},
    status_http::{mutate, read, send},
    *,
};
use serde_json::{Value, json};
use std::{collections::HashMap, io::BufReader};

const SAM: &str = "https://peer.test/users/sam";
const PAT: &str = "https://peer.test/users/pat";

/// The first word of each post, and who shares it
fn words(page: &Value) -> Vec<String> {
    let word = |post: &Value| {
        let text = post["content"].as_str().unwrap().replace("<p>", "");
        text.split([' ', '<']).next().unwrap().to_owned()
    };
    page.as_array()
        .unwrap()
        .iter()
        .map(|post| match &post["reblog"] {
            Value::Null => word(post),
            original => format!(
                "{}>{}",
                post["account"]["username"].as_str().unwrap(),
                word(original)
            ),
        })
        .collect()
}

/// A page and its links. Home answers 206 while the worker still prepares it.
fn page(path: &str, key: u8) -> (String, Value) {
    let headers = match key {
        0 => String::new(),
        _ => format!("Authorization: Bearer {key:064x}\r\n"),
    };
    let answer = request_with_body("GET", path, "", "", &headers);
    let (headers, body) = answer.split_once("\r\n\r\n").unwrap();
    assert!(["200", "206"].contains(&&headers[9..12]), "{path} {answer}");
    (headers.to_owned(), serde_json::from_str(body).unwrap())
}

fn id(entity: &Value) -> String {
    entity["id"].as_str().unwrap().to_owned()
}

pub(super) fn publish(key: u8, text: &str, more: &str) -> String {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("status", text)
        .finish();
    let body = format!("{body}&visibility=public{more}");
    id(&send("/api/v1/statuses", key, &body, text))
}

fn mute(peer: i64, op: &str, body: Value, key: u8, status: u16) -> Value {
    let path = format!("/api/v1/accounts/{peer}/{op}");
    let (code, answer) = act(&path, "application/json", &body.to_string(), key);
    assert_eq!(code, status, "{path} {answer}");
    if status == 200 {
        let read = format!("/api/v1/accounts/relationships?id={peer}&with_suspended=true");
        assert_eq!(feed(&read, key, 200).1, json!([answer]));
    }
    answer
}

type Places = HashMap<&'static str, Vec<String>>;

/// What is missing in one place. The rest is still there in the same order,
/// except for the next boost of a post that has lost its first one.
fn gone(before: &Places, now: &Places, place: &str) -> Vec<String> {
    let [before, now] = [&before[place], &now[place]];
    let (kept, mut gone): (Vec<_>, Vec<_>) =
        before.iter().cloned().partition(|word| now.contains(word));
    let mut rest = now.clone();
    rest.retain(|word| before.contains(word) || word != "carol>twice");
    assert_eq!(rest, kept, "{place}");
    gone.sort();
    gone
}

/// Alice follows both others and Sam from another server. Pat is a stranger.
pub(super) async fn world() -> (Cluster, Server, sqlx::PgConnection, [i64; 3], [i64; 2]) {
    let (cluster, server, mut db, people) = local_accounts().await;
    for (account, key) in people.into_iter().zip(1..) {
        grant(&mut db, account, key, "read").await;
        scopes(&mut db, key, "read write").await;
    }
    let mut peers = [0; 2];
    for (peer, (uri, name)) in peers.iter_mut().zip([(SAM, "sam"), (PAT, "pat")]) {
        *peer = sqlx::query_scalar(
            "SELECT fedis.cache_actor($1,$2,'peer.test','key'||$2,'pem',$1||'/inbox',NULL)",
        )
        .bind(uri)
        .bind(name)
        .fetch_one(&mut db)
        .await
        .unwrap();
    }
    let [alice, bob, carol] = people;
    for followed in [bob, carol, peers[0]] {
        sql(
            &mut db,
            &format!("INSERT INTO fedis.local_follows(follower,followed,active) VALUES ({alice},{followed},true)"),
        )
        .await;
    }
    (cluster, server, db, people, peers)
}

/// A post from another server that names these people
pub(super) async fn remote(
    db: &mut sqlx::PgConnection,
    author: i64,
    text: &str,
    named: &[&str],
) -> String {
    let id: i64 = sqlx::query_scalar(
        "WITH post AS (INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,
                received_at,content_html,audience)
             SELECT greatest(max(id)+1,(extract(epoch FROM now())*1000)::bigint<<16),$1,
                'https://peer.test/'||md5($2),'https://peer.test/',now(),now(),'<p>'||$2||'</p>','public'
             FROM fedis.posts RETURNING id,object_uri)
         INSERT INTO fedis.incoming_notes(uri,author,fingerprint,audience,named)
             SELECT object_uri,(SELECT actor_uri FROM fedis.account_ids WHERE id=$1),'x','public',$3
             FROM post RETURNING (SELECT id FROM post)",
    )
    .bind(author)
    .bind(text)
    .bind(named)
    .fetch_one(db)
    .await
    .unwrap();
    id.to_string()
}

/// Wait until the worker has nothing to do any more.
pub(super) async fn settle(db: &mut sqlx::PgConnection) {
    let start = Instant::now();
    while sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM fedis.jobs WHERE run_at<=now() OR lease_until IS NOT NULL)",
    )
    .fetch_one(&mut *db)
    .await
    .unwrap()
    {
        if start.elapsed() > Duration::from_secs(15) {
            let waiting: Option<String> = sqlx::query_scalar(
                "SELECT string_agg(to_jsonb(j)::text,' ') FROM fedis.jobs j
                 WHERE run_at<=now() OR lease_until IS NOT NULL",
            )
            .fetch_one(&mut *db)
            .await
            .unwrap();
            panic!(
                "the worker is still busy at {:?}: {waiting:?}",
                std::time::SystemTime::now()
            );
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn mute_commands() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol], [sam, _]) = world().await;
    for (key, scope) in [
        (5, "read"),
        (6, "write:mutes"),
        (7, "write:blocks"),
        (8, "follow"),
        (9, "read:mutes"),
        (10, "read:blocks"),
    ] {
        grant(&mut db, alice, key, scope).await;
    }
    grant_editor(&mut db, alice, carol).await.unwrap();

    // Who may
    let command = |op: &str| format!("/api/v1/accounts/{bob}/{op}");
    for op in ["mute", "unmute"] {
        assert_eq!(act(&command(op), "", "", 0).0, 401);
        for (key, code) in [(4, 403), (5, 403), (6, 200), (7, 403), (8, 200), (9, 403)] {
            assert_eq!(act(&command(op), "", "", key).0, code, "{op} {key}");
        }
        mute(alice, op, json!({}), 1, 403);
        mute(404, op, json!({}), 1, 404);
        assert_eq!(act("/api/v1/accounts/x/mute", "", "", 1).0, 404);
    }
    let list = "/api/v1/mutes";
    for (key, code) in [
        (0, 401),
        (4, 403),
        (5, 200),
        (6, 403),
        (8, 200),
        (9, 200),
        (10, 403),
    ] {
        feed(list, key, code);
    }

    // The choices
    let state = |answer: &Value| {
        let end = answer["muting_expires_at"].as_str().map(|end| {
            let end =
                time::OffsetDateTime::parse(end, &time::format_description::well_known::Rfc3339)
                    .unwrap();
            (end - time::OffsetDateTime::now_utc()).whole_seconds()
        });
        let of = |field: &str| answer[field].as_bool().unwrap();
        (of("muting"), of("muting_notifications"), end)
    };
    let nothing = feed(&format!("/api/v1/accounts/relationships?id={bob}"), 1, 200).1;
    assert_eq!(state(&nothing[0]), (false, false, None));
    for (body, alerts, seconds) in [
        (json!({}), true, None),
        (json!({"notifications":false}), false, None),
        (json!({"duration":600}), true, Some(600)),
        (
            json!({"duration":"60","notifications":"0"}),
            false,
            Some(60),
        ),
        (json!({"duration":0,"notifications":null}), true, None),
        (
            json!({"duration":4_294_967_295_u32,"other":[]}),
            true,
            Some(4_294_967_295),
        ),
        (json!({"duration":null}), true, None),
    ] {
        let (muting, hides, end) = state(&mute(bob, "mute", body.clone(), 1, 200));
        assert_eq!((muting, hides), (true, alerts), "{body}");
        assert_eq!(end.is_some(), seconds.is_some());
        if let (Some(end), Some(seconds)) = (end, seconds) {
            assert!((seconds - 5..=seconds).contains(&end), "{body} {end}");
        }
    }
    let form = "application/x-www-form-urlencoded";
    let answer = act(&command("mute"), form, "notifications=false&duration=30", 1).1;
    assert!(matches!(state(&answer), (true, false, Some(25..=30))));
    let answer = act(&command("mute?duration=90"), "", "", 1).1;
    assert!(matches!(state(&answer), (true, true, Some(85..=90))));
    for body in [
        r#"{"duration":-5}"#,
        r#"{"duration":1.5}"#,
        r#"{"duration":true}"#,
        r#"{"duration":"soon"}"#,
        r#"{"duration":4294967296}"#,
        r#"{"duration":1,"duration":2}"#,
        r#"{"notifications":1}"#,
        r#"{"notifications":"no"}"#,
        "[",
    ] {
        assert_eq!(
            act(&command("mute"), "application/json", body, 1).0,
            400,
            "{body}"
        );
    }
    assert!(matches!(
        state(&act(&command("block"), "", "", 1).1),
        (true, true, Some(_))
    ));
    assert_eq!(mute(bob, "unmute", json!({}), 1, 200)["blocking"], true);
    assert_eq!(act(&command("unblock"), "", "", 1).0, 200);
    let mut after = mute(bob, "unmute", json!({}), 1, 200);
    // Only the block ended the follow.
    for field in ["following", "showing_reblogs"] {
        after[field] = nothing[0][field].clone();
    }
    assert_eq!(json!([after]), nothing);

    // The list. A choice that changes keeps its place, and a removed entry its cursor.
    for peer in [carol, bob, sam] {
        mute(peer, "mute", json!({}), 1, 200);
    }
    mute(carol, "mute", json!({"duration":3600}), 1, 200);
    let (_, all) = feed(list, 1, 200);
    assert_eq!(names(&all), ["sam@peer.test", "bob", "carol"]);
    assert_eq!(all[0]["mute_expires_at"], Value::Null);
    let end = all[2]["mute_expires_at"].as_str().unwrap();
    assert!(end.len() == 24 && end.ends_with('Z'), "{end}");
    let profile = feed(&format!("/api/v1/accounts/{bob}"), 1, 200).1;
    for (field, value) in profile.as_object().unwrap() {
        assert_eq!(&all[1][field], value);
    }
    let (headers, page) = feed(&format!("{list}?limit=1"), 1, 200);
    assert_eq!(names(&page), ["sam@peer.test"]);
    let older = link(&headers, "next");
    let (headers, page) = feed(&older, 1, 200);
    assert_eq!(names(&page), ["bob"]);
    mute(bob, "unmute", json!({}), 1, 200);
    assert_eq!(names(&feed(&link(&headers, "next"), 1, 200).1), ["carol"]);
    assert_eq!(
        names(&feed(&link(&headers, "prev"), 1, 200).1),
        ["sam@peer.test"]
    );
    for query in ["limit=0", "limit=41", "max_id=x"] {
        feed(&format!("{list}?{query}"), 1, 400);
    }

    // Nobody starts anything with a suspended profile, but anything can end.
    for hold in [true, false] {
        sql(
            &mut db,
            &format!("UPDATE fedis.accounts SET suspended={hold} WHERE id={sam}"),
        )
        .await;
        let shown: &[&str] = if hold {
            &["carol"]
        } else {
            &["sam@peer.test", "carol"]
        };
        assert_eq!(names(&feed(list, 1, 200).1), shown);
        mute(sam, "mute", json!({}), 1, if hold { 404 } else { 200 });
    }
    sql(
        &mut db,
        &format!("UPDATE fedis.accounts SET suspended=true WHERE id={sam}"),
    )
    .await;
    assert!(!state(&mute(sam, "unmute", json!({}), 1, 200)).0);

    // The other side learns nothing.
    mute(alice, "unmute", json!({}), 3, 200);
    assert_eq!(feed(list, 3, 200).1, json!([]));
    let seen = |key| {
        let path = format!("/api/v1/accounts/relationships?id={alice}");
        let profile = format!("/api/v1/accounts/{alice}");
        (feed(&path, key, 200).1, feed(&profile, key, 200).1)
    };
    let before = seen(3);
    mute(carol, "unmute", json!({}), 1, 200);
    assert_eq!(seen(3), before);

    // The database checks the scopes itself.
    let post = publish(3, "post", "");
    for call in [
        format!("mute_person(digest,{bob},true,true,NULL)"),
        format!("mute_thread(digest,{post},true)::text"),
    ] {
        for (key, scope) in [(9, "read:mutes"), (10, "read:blocks")] {
            let query =
                format!("SELECT fedis.{call} FROM (SELECT sha256('{key:064x}') AS digest) k");
            let answer = sqlx::query_scalar::<_, Option<String>>(sqlx::AssertSqlSafe(query))
                .fetch_one(&mut db)
                .await;
            assert!(matches!(answer, Err(_) | Ok(None)), "{call} {scope}");
        }
    }
    // Muting takes the permission to block. The one to follow is not enough.
    // Without triggers the change does not end the tokens.
    let denied = format!(
        "SET session_replication_role=replica;
         INSERT INTO fedis.membership_permissions SELECT id,'manage_blocks',false
             FROM fedis.account_memberships WHERE account_id={alice};
         RESET session_replication_role"
    );
    sql(&mut db, &denied).await;
    feed(list, 1, 403);
    feed(&format!("/api/v1/accounts/{alice}/followers"), 1, 200);
    mute(bob, "mute", json!({}), 1, 403);
    mutate("POST", &format!("{post}/mute"), 1, "", &[403]);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn muted_people_in_pages() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol], [sam, pat]) = world().await;
    defer_home(&mut db).await;
    sql(&mut db, "UPDATE fedis.accounts SET indexable=true").await;
    grant_editor(&mut db, alice, carol).await.unwrap();
    send("/api/v1/tags/news/follow", 1, "", "tag");
    let list = id(&send(
        "/api/v1/lists",
        1,
        "title=L&replies_policy=followed",
        "list",
    ));
    let members = format!("account_ids[]={bob}&account_ids[]={carol}&account_ids[]={sam}");
    send(
        &format!("/api/v1/lists/{list}/accounts"),
        1,
        &members,
        "members",
    );
    let share = |post: &str, key: u8| mutate("POST", &format!("{post}/reblog"), key, "", &[200]);
    const BOB: &str = "https://one.test/users/bob";

    let stranger = remote(&mut db, pat, "stranger #news", &[]).await;
    remote(&mut db, pat, "stranger-names #news", &[BOB]).await;
    let far = remote(&mut db, sam, "sam", &[]).await;
    remote(&mut db, sam, "sam-names", &[PAT, BOB]).await;
    let bobs = publish(2, "bob", "&quote_approval_policy=public");
    publish(2, "bob-news #news", "");
    let early = publish(2, "bob-early", "");
    publish(3, "carol", "");
    publish(3, "carol-names @bob", "");
    let quote = publish(3, "carol-quotes", &format!("&quoted_status_id={bobs}"));
    publish(3, "carol-to-bob", &format!("&in_reply_to_id={bobs}"));
    publish(1, "alice @bob", "");
    publish(1, "alice-to-bob", &format!("&in_reply_to_id={bobs}"));
    share(&stranger, 2);
    share(&early, 3);
    share(&far, 3);
    share(&bobs, 1);
    // Whoever shares it first decides who is shown. Without them it is the next one.
    let twice = remote(&mut db, pat, "twice", &[]).await;
    share(&twice, 3);
    share(&twice, 2);

    let places = [
        ("home", "/api/v1/timelines/home?limit=40".to_owned()),
        (
            "by original",
            "/api/v1/timelines/home?limit=40&home_order=original".into(),
        ),
        ("list", format!("/api/v1/timelines/list/{list}?limit=40")),
        ("public", "/api/v1/timelines/public?limit=40".into()),
        ("tag", "/api/v1/timelines/tag/news?limit=40".into()),
        ("bob", format!("/api/v1/accounts/{bob}/statuses?limit=40")),
        (
            "carol",
            format!("/api/v1/accounts/{carol}/statuses?limit=40"),
        ),
        (
            "alice",
            format!("/api/v1/accounts/{alice}/statuses?limit=40"),
        ),
    ];
    // Everybody but Alice's team gets 404 for the list.
    let look = |key: u8| -> Places {
        let team = [1, 4].contains(&key);
        let open = places.iter().filter(|(place, _)| team || *place != "list");
        open.map(|(place, path)| (*place, words(&page(path, key).1)))
            .collect()
    };
    let before = look(1);
    assert_eq!(before["home"].len(), 18, "{:?}", before["home"]);
    let others = look(3);

    mute(bob, "mute", json!({"notifications":false}), 1, 200);
    let now = look(1);
    let far_and_near = [
        "bob",
        "bob-early",
        "bob-news",
        "bob>stranger",
        "bob>twice",
        "carol-names",
    ];
    for place in ["home", "by original"] {
        let mut all = far_and_near.to_vec();
        all.extend(["carol>bob-early", "sam-names", "stranger-names"]);
        assert_eq!(gone(&before, &now, place), all, "{place}");
        assert!(now[place].contains(&"carol>twice".to_owned()));
    }
    let mut all = far_and_near.to_vec();
    all.extend(["carol>bob-early", "sam-names"]);
    assert_eq!(gone(&before, &now, "list"), all);
    // Pages for everybody only leave out what a muted person wrote or shared.
    assert_eq!(
        gone(&before, &now, "public"),
        [
            "bob",
            "bob-early",
            "bob-news",
            "bob>stranger",
            "bob>twice",
            "carol>bob-early"
        ]
    );
    assert_eq!(gone(&before, &now, "tag"), ["bob-news"]);
    assert_eq!(gone(&before, &now, "bob"), [""; 0]);
    assert_eq!(gone(&before, &now, "carol"), ["carol>bob-early"]);
    assert_eq!(gone(&before, &now, "alice"), [""; 0]);
    assert!(now["home"].contains(&"alice>bob".to_owned()));
    // The whole team sees less, others and visitors do not.
    assert_eq!(look(4)["home"], now["home"]);
    assert_eq!(look(3), others);
    assert!(words(&feed(&places[3].1, 0, 200).1).contains(&"bob".to_owned()));

    // Everything opens from its address, and the numbers stay.
    let count = |post: &str| {
        let post = read(post, 1, 200);
        ["replies_count", "reblogs_count", "quotes_count"].map(|n| post[n].as_i64().unwrap())
    };
    assert_eq!((count(&bobs), count(&early)), ([2, 1, 1], [0, 1, 0]));
    feed(&format!("/api/v1/accounts/{bob}"), 1, 200);
    feed("/api/v1/accounts/lookup?acct=bob", 1, 200);
    for path in [
        "/api/v1/accounts/search?q=bob",
        "/api/v2/search?type=accounts&q=bob",
    ] {
        let found = feed(path, 1, 200).1;
        let found = found.get("accounts").unwrap_or(&found);
        assert_eq!(names(found), ["bob"], "{path}");
    }
    let search = |word: &str| {
        let path = format!("/api/v2/search?type=statuses&q={word}+in:public");
        words(&feed(&path, 1, 200).1["statuses"])
    };
    assert_eq!(search("bob-early"), [""; 0]);
    for word in ["carol-names", "carol-quotes"] {
        assert_eq!(search(word), [word]);
    }
    let quoted = |key| {
        let quote = &read(&quote, key, 200)["quote"];
        (
            quote["state"].as_str().unwrap().to_owned(),
            id(&quote["quoted_status"]),
        )
    };
    assert_eq!(quoted(1), ("muted_account".into(), bobs.clone()));
    for key in [0, 2, 3] {
        assert_eq!(quoted(key), ("accepted".into(), bobs.clone()));
    }

    // Another server, a mute that has run out, and the way back
    mute(bob, "unmute", json!({}), 1, 200);
    assert_eq!(look(1), before);
    mute(sam, "mute", json!({}), 1, 200);
    let now = look(1);
    assert_eq!(
        gone(&before, &now, "home"),
        ["carol>sam", "sam", "sam-names"]
    );
    assert_eq!(gone(&before, &now, "carol"), ["carol>sam"]);
    sql(&mut db, "UPDATE fedis.mutes SET expires_at=now()").await;
    assert_eq!(look(1), before);
    assert_eq!(feed("/api/v1/mutes", 1, 200).1, json!([]));
    mute(pat, "mute", json!({}), 1, 200);
    let left: Vec<i64> = sqlx::query_scalar("SELECT muted FROM fedis.mutes")
        .fetch_all(&mut db)
        .await
        .unwrap();
    assert_eq!(left, [pat]);
    assert_eq!(
        gone(&before, &look(1), "home"),
        [
            "bob>stranger",
            "bob>twice",
            "sam-names",
            "stranger",
            "stranger-names"
        ]
    );
    mute(pat, "unmute", json!({}), 1, 200);

    // A page reaches across hundreds of posts by a muted person.
    sql(
        &mut db,
        &format!(
            "INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,content_html,audience)
             SELECT max(id)+n,{sam},'https://peer.test/m'||n,'url',now(),now(),'<p>many</p>','public'
             FROM fedis.posts,generate_series(1,600) n GROUP BY n"
        ),
    )
    .await;
    remote(&mut db, sam, "latest", &[]).await;
    mute(sam, "mute", json!({}), 1, 200);
    for (name, path) in &places[..4] {
        let start = path.replace("limit=40", "limit=5");
        let (headers, first) = page(&start, 1);
        let first = words(&first);
        assert_eq!(first.len(), 5, "{name}");
        let (_, next) = page(&link(&headers, "next"), 1);
        let whole: Vec<_> = before[name]
            .iter()
            .filter(|w| !w.contains("sam"))
            .take(10)
            .cloned()
            .collect();
        assert_eq!([first, words(&next)].concat()[..10], whole[..], "{name}");
    }
    // Home and lists do not even look at them, however many there are.
    for call in [
        "home_page(digest,0,NULL,false,5,20,'{}',false,false,false)".to_owned(),
        "home_original_page(digest,0,NULL,false,5,20,'{}',false,false,false,0,NULL)".into(),
        format!("list_page(digest,0,NULL,false,5,20,'{{}}',false,false,{list})"),
    ] {
        let found = format!(
            "SELECT count(s.*) FROM (SELECT sha256('{:064x}') AS digest) key,fedis.{call} s",
            1
        );
        let found: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(found))
            .fetch_one(&mut db)
            .await
            .unwrap();
        assert_eq!(found, 5, "{call}");
    }
}

/// A block takes the same posts out of home as a mute, but it knows no exceptions.
#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn posts_that_name_a_blocked_person() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [_, bob, carol], [sam, pat]) = world().await;
    defer_home(&mut db).await;
    const CAROL: &str = "https://one.test/users/carol";
    let list = id(&send(
        "/api/v1/lists",
        1,
        "title=L&replies_policy=followed",
        "list",
    ));
    let members = format!("account_ids[]={bob}&account_ids[]={sam}");
    let path = format!("/api/v1/lists/{list}/accounts");
    send(&path, 1, &members, "members");

    let far = remote(&mut db, pat, "stranger-names", &[CAROL]).await;
    remote(&mut db, sam, "sam", &[]).await;
    remote(&mut db, sam, "sam-names", &[CAROL]).await;
    publish(1, "alice @carol", "");
    publish(2, "bob", "");
    publish(2, "bob-names @carol", "");
    publish(3, "carol", "");
    mutate("POST", &format!("{far}/reblog"), 2, "", &[200]);
    let look = |key: u8| -> Places {
        [
            ("home", "/api/v1/timelines/home?limit=40".to_owned()),
            ("list", format!("/api/v1/timelines/list/{list}?limit=40")),
            ("public", "/api/v1/timelines/public?limit=40".into()),
            ("bob", format!("/api/v1/accounts/{bob}/statuses?limit=40")),
        ]
        .into_iter()
        .filter(|(place, _)| key == 1 || *place != "list")
        .map(|(place, path)| (place, words(&page(&path, key).1)))
        .collect()
    };
    let block = |op: &str| {
        let path = format!("/api/v1/accounts/{carol}/{op}");
        assert_eq!(act(&path, "", "", 1).0, 200);
    };
    let [before, bobs, carols] = [1, 2, 3].map(look);
    assert_eq!(before["home"].len(), 7, "{:?}", before["home"]);
    block("block");
    let now = look(1);
    let named = ["bob-names", "bob>stranger-names", "sam-names"];
    assert_eq!(
        gone(&before, &now, "home"),
        [&named[..2], &["carol"], &named[2..]].concat()
    );
    assert_eq!(gone(&before, &now, "list"), named);
    // Everywhere else only the posts of that person are missing.
    assert_eq!(gone(&before, &now, "public"), ["carol"]);
    assert_eq!(gone(&before, &now, "bob"), [""; 0]);
    // It is a matter of whoever blocks. Bob sees what he has seen before.
    assert_eq!(look(2), bobs);
    assert_eq!(gone(&carols, &look(3), "bob"), [""; 0]);

    block("unblock");
    // The follow does not return, but whatever others wrote does.
    let now = look(1);
    let rest: Vec<_> = before["home"]
        .iter()
        .filter(|word| *word != "carol")
        .collect();
    assert_eq!(now["home"].iter().collect::<Vec<_>>(), rest);
}

/// What home leaves out is no news either, also without any mute.
#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn alerts_that_name_a_blocked_person() {
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut db, [_, _, carol], _) = world().await;
    let mut watch = <sqlx::PgConnection as sqlx::Connection>::connect_with(&cluster.primary())
        .await
        .unwrap();
    sql(&mut db, "UPDATE fedis.local_follows SET notify=true").await;
    let block = |op: &str| {
        let path = format!("/api/v1/accounts/{carol}/{op}");
        assert_eq!(act(&path, "", "", 1).0, 200);
    };
    let mut told = async |n: u8| {
        publish(2, &format!("news{n}"), "");
        publish(2, &format!("names{n} @carol"), "");
        publish(2, &format!("both{n} @alice @carol"), "");
        settle(&mut watch).await;
        let mut found = inbox(1);
        found.retain(|alert| alert.ends_with(&n.to_string()));
        found
    };
    let all = |n: u8| {
        ["mention both", "status names", "status news"].map(|alert| format!("bob {alert}{n}"))
    };
    assert_eq!(told(1).await, all(1));
    block("block");
    assert_eq!(told(2).await, ["bob status news2"]);
    block("unblock");
    assert_eq!(told(3).await, all(3));
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn muted_people_in_threads() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [_, bob, carol], _) = world().await;
    defer_home(&mut db).await;
    let answer = |key, text, parent: &str| publish(key, text, &format!("&in_reply_to_id={parent}"));
    let root = publish(3, "root", "");
    let first = answer(2, "bob-first", &root);
    let below = answer(3, "below", &first);
    let deep = answer(2, "bob-deep", &below);
    let last = answer(1, "last", &deep);
    answer(1, "side", &root);
    let context = |post: &str, key: u8| {
        let answer = feed(&format!("/api/v1/statuses/{post}/context"), key, 200).1;
        (words(&answer["ancestors"]), words(&answer["descendants"]))
    };
    let all = |a: &[&str], b: &[&str]| {
        let own = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        (own(a), own(b))
    };
    let whole = all(&[], &["bob-first", "below", "bob-deep", "last", "side"]);
    assert_eq!(context(&root, 1), whole);
    mute(bob, "mute", json!({}), 1, 200);
    // What stands below a missing answer stays in its place.
    assert_eq!(context(&root, 1), all(&[], &["below", "last", "side"]));
    assert_eq!(context(&first, 1), all(&["root"], &["below", "last"]));
    assert_eq!(context(&last, 1), all(&["root", "below"], &[]));
    assert_eq!(read(&first, 1, 200)["in_reply_to_id"], root);
    assert_eq!(read(&below, 1, 200)["in_reply_to_id"], first);
    for key in [0, 2, 3] {
        assert_eq!(context(&root, key), whole);
    }
    // The post itself is always there, even if its author is muted.
    mute(carol, "mute", json!({}), 1, 200);
    assert_eq!(context(&root, 1), all(&[], &["last", "side"]));
}

/// Everything on a stream up to the post with this text
fn heard(stream: &mut BufReader<TcpStream>, last: &str) -> Vec<String> {
    let mut seen = vec![];
    while seen
        .last()
        .is_none_or(|found: &String| !found.ends_with(last))
    {
        let Some(event) = line(stream).strip_prefix("event: ").map(str::to_owned) else {
            continue;
        };
        let data = line(stream);
        let data = data.strip_prefix("data: ").unwrap();
        seen.push(match event.as_str() {
            "delete" => format!("delete {data}"),
            "notification" => {
                let alert: Value = serde_json::from_str(data).unwrap();
                format!(
                    "{} {}",
                    alert["type"].as_str().unwrap(),
                    words(&json!([alert["status"]]))[0]
                )
            }
            _ => format!(
                "{event} {}",
                words(&json!([serde_json::from_str::<Value>(data).unwrap()]))[0]
            ),
        });
    }
    seen
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn mutes_on_open_streams() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol], [_, pat]) = world().await;
    defer_home(&mut db).await;
    grant_editor(&mut db, alice, carol).await.unwrap();
    send("/api/v1/tags/news/follow", 1, "", "tag");
    let list = id(&send("/api/v1/lists", 1, "title=L", "list"));
    let members = format!("account_ids[]={bob}&account_ids[]={carol}");
    send(
        &format!("/api/v1/lists/{list}/accounts"),
        1,
        &members,
        "members",
    );
    let mut strangers = vec![];
    for n in 1..=3 {
        strangers.push(remote(&mut db, pat, &format!("stranger {n}"), &[]).await);
    }
    let old = publish(2, "old", "");
    let mut streams = [
        open("user", 1),
        open("user", 4),
        open(&format!("list?list={list}"), 1),
    ];
    let mut round = |n: &str| {
        let own = publish(2, &format!("bob{n}"), "");
        publish(3, &format!("names{n} @bob"), "");
        mutate("POST", &format!("{own}/reblog"), 3, "", &[200]);
        let stranger = strangers.pop().unwrap();
        mutate("POST", &format!("{stranger}/reblog"), 2, "", &[200]);
        publish(3, &format!("end{n}"), "");
        // An event carries the text of the moment, so the edit waits for the others.
        let mut events = streams
            .each_mut()
            .map(|stream| heard(stream, &format!("end{n}")));
        mutate("PUT", &own, 2, &format!("status=changed{n}"), &[200]);
        publish(3, &format!("last{n}"), "");
        for (events, stream) in events.iter_mut().zip(&mut streams) {
            events.extend(heard(stream, &format!("last{n}")));
            // The streams can open before this one is on its way.
            events.retain(|event| event != "update old");
        }
        events
    };
    let everything = |n: &str| {
        [
            format!("update bob{n}"),
            format!("update names{n}"),
            format!("update carol>bob{n}"),
            "update bob>stranger".into(),
            format!("update end{n}"),
            format!("status.update changed{n}"),
            format!("update last{n}"),
        ]
    };
    for events in round("1") {
        assert_eq!(events, everything("1"));
    }
    mute(bob, "mute", json!({"duration":3600}), 1, 200);
    for events in round("2") {
        assert_eq!(events, ["update end2", "update last2"]);
    }
    // Nothing happens at the end of the time. The next post simply arrives.
    sql(
        &mut db,
        "UPDATE fedis.mutes SET expires_at=clock_timestamp()+interval '200 ms'",
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    for events in round("3") {
        assert_eq!(events, everything("3"));
    }
    let state = feed(&format!("/api/v1/accounts/relationships?id={bob}"), 1, 200).1;
    assert_eq!(
        (&state[0]["muting"], &state[0]["muting_expires_at"]),
        (&json!(false), &Value::Null)
    );

    // Whoever still shows a post of a muted person learns that it is gone.
    mute(bob, "mute", json!({}), 1, 200);
    mutate("DELETE", &old, 2, "", &[200]);
    publish(3, "gone", "");
    for stream in &mut streams {
        assert_eq!(
            heard(stream, "gone"),
            [format!("delete {old}"), "update gone".into()]
        );
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn alerts_about_muted_people() {
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut db, [_, bob, _], _) = world().await;
    let mut watch = <sqlx::PgConnection as sqlx::Connection>::connect_with(&cluster.primary())
        .await
        .unwrap();
    sql(&mut db, "UPDATE fedis.local_follows SET notify=true").await;
    let mine = publish(1, "mine", "");
    let mut round = async |n: u8| {
        let own = publish(2, &format!("bob{n}"), "");
        publish(2, &format!("hello{n} @alice"), "");
        publish(3, &format!("carol{n}"), "");
        publish(3, &format!("names{n} @bob"), "");
        publish(3, &format!("both{n} @alice @bob"), "");
        publish(
            3,
            &format!("answer{n} @alice"),
            &format!("&in_reply_to_id={own}"),
        );
        publish(3, &format!("only{n} @alice"), "");
        let change = |op: &str| mutate("POST", &format!("{mine}/{op}"), 2, "", &[200]);
        change("favourite");
        change("reblog");
        settle(&mut watch).await;
        let alerts = inbox(1);
        change("unfavourite");
        change("unreblog");
        settle(&mut watch).await;
        alerts
    };
    let carols = |n: u8, parts: &[&str]| -> Vec<String> {
        parts
            .iter()
            .map(|part| format!("carol {part}{n}"))
            .collect()
    };
    let bobs = |n: u8, parts: &[&str]| -> Vec<String> {
        parts
            .iter()
            .map(|part| format!("bob {part}").replace('#', &n.to_string()))
            .collect()
    };
    let sum = |parts: &[Vec<String>]| {
        let mut all = parts.concat();
        all.sort();
        all
    };
    const ALL: [&str; 5] = [
        "status carol",
        "status names",
        "mention both",
        "mention answer",
        "mention only",
    ];
    const HIS: [&str; 4] = [
        "status bob#",
        "mention hello#",
        "favourite mine",
        "reblog mine",
    ];
    let first = sum(&[carols(1, &ALL), bobs(1, &HIS)]);
    assert_eq!(round(1).await, first);
    let lasting = bobs(1, &HIS[..2]);

    // What others wrote before stays, even if it names the muted person.
    mute(bob, "mute", json!({}), 1, 200);
    let before = carols(1, &ALL);
    assert_eq!(inbox(1), sum(std::slice::from_ref(&before)));
    let quiet = ["status carol", "mention only"];
    let second = [before, carols(2, &quiet)].concat();
    assert_eq!(round(2).await, sum(std::slice::from_ref(&second)));
    let his = [
        "alice follow -",
        "carol mention both1",
        "carol mention both2",
        "carol mention names1",
        "carol mention names2",
    ];
    assert_eq!(inbox(2), his);

    // Alerts are back, but a post that is missing at home is still no news.
    mute(bob, "mute", json!({"notifications":false}), 1, 200);
    let third = [
        second,
        carols(
            3,
            &[
                "status carol",
                "mention both",
                "mention answer",
                "mention only",
            ],
        ),
    ]
    .concat();
    let shown = sum(&[third.clone(), lasting.clone(), bobs(3, &HIS[1..])]);
    assert_eq!(round(3).await, shown);
    // What was missing during a mute does not come back with its end.
    mute(bob, "mute", json!({"duration":3600}), 1, 200);
    assert_eq!(inbox(1), sum(std::slice::from_ref(&third)));
    sql(&mut db, "UPDATE fedis.mutes SET expires_at=now()").await;
    let end = sum(&[
        third,
        lasting,
        bobs(3, &HIS[1..2]),
        carols(4, &ALL),
        bobs(4, &HIS),
    ]);
    assert_eq!(round(4).await, end);
}

/// Who did what, without an order, because two jobs can finish in either one
fn inbox(key: u8) -> Vec<String> {
    let path = "/api/v1/notifications?limit=40";
    let page = feed(path, key, 200).1;
    let mut seen: Vec<_> = page
        .as_array()
        .unwrap()
        .iter()
        .map(|alert| {
            let post = match &alert["status"] {
                Value::Null => "-".to_owned(),
                status => words(&json!([status])).remove(0),
            };
            let [who, kind] =
                [&alert["account"]["username"], &alert["type"]].map(|v| v.as_str().unwrap());
            format!("{who} {kind} {post}")
        })
        .collect();
    let count = feed("/api/v1/notifications/unread_count", key, 200).1;
    assert_eq!(count["count"], seen.len());
    seen.sort();
    seen
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn muted_conversations() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, _, carol], [sam, _]) = world().await;
    for (key, scope) in [
        (5, "read write:mutes"),
        (6, "write:mutes"),
        (7, "read follow"),
    ] {
        grant(&mut db, alice, key, "read").await;
        scopes(&mut db, key, scope).await;
    }
    grant_editor(&mut db, alice, carol).await.unwrap();
    let answer =
        |key, text: &str, parent: &str| publish(key, text, &format!("&in_reply_to_id={parent}"));
    let root = publish(1, "root", "&quote_approval_policy=public");
    let first = answer(2, "first", &root);
    let second = answer(3, "second @alice", &first);
    let side = answer(3, "side @alice", &root);
    let other = publish(1, "other", "");
    settle(&mut db).await;
    let before = inbox(1);
    assert_eq!(before, ["carol mention second", "carol mention side"]);

    let act = |post: &str, op: &str, key: u8, code: u16| {
        mutate("POST", &format!("{post}/{op}"), key, "", &[code])
    };
    let muted = |key: u8| {
        [&root, &first, &second, &side, &other].map(|post| read(post, key, 200)["muted"].clone())
    };
    let [all, none] = [[true, true, true, true, false], [false; 5]].map(|s| s.map(Value::from));
    assert_eq!(muted(1), none);
    for (key, code) in [(4, 403), (6, 403), (7, 403), (5, 200)] {
        for op in ["mute", "unmute"] {
            act(&second, op, key, code);
        }
    }
    act("404", "mute", 1, 404);
    let hidden = publish(3, "hidden", "").clone();
    sql(
        &mut db,
        &format!("UPDATE fedis.posts SET audience='direct' WHERE id={hidden}"),
    )
    .await;
    act(&hidden, "mute", 1, 404);

    // It does not matter which post of a conversation somebody picks.
    let answered = act(&second, "mute", 1, 200);
    assert_eq!(
        (id(&answered), &answered["muted"]),
        (second.clone(), &json!(true))
    );
    assert_eq!(muted(1), all);
    act(&side, "mute", 1, 200);
    // The team sees it, nobody else does.
    act(&other, "mute", 2, 200);
    assert_eq!(muted(4), all);
    let his = [false, false, false, false, true].map(Value::from);
    assert_eq!(muted(2), his);
    assert_eq!(muted(0), [const { Value::Null }; 5]);
    // Everything stays where it is and opens from its address.
    let home = words(&page("/api/v1/timelines/home?limit=40", 1).1);
    for word in ["root", "first", "second", "side"] {
        assert!(home.contains(&word.to_owned()), "{word}");
    }
    let context = feed(&format!("/api/v1/statuses/{root}/context"), 1, 200).1;
    assert_eq!(words(&context["descendants"]), ["first", "second", "side"]);
    assert_eq!(inbox(1), before);

    // Nothing in it calls any more, also below a post that is gone.
    mutate("DELETE", &first, 2, "", &[200]);
    let talk = |n: u8| {
        answer(3, &format!("below{n} @alice"), &second);
        answer(3, &format!("beside{n} @alice"), &root);
        publish(3, &format!("new{n} @alice"), "");
        publish(
            2,
            &format!("quote{n}"),
            &format!("&quoted_status_id={root}"),
        );
        for post in [&root, &other] {
            act(post, "favourite", 3, 200);
            act(post, "reblog", 3, 200);
        }
    };
    let mut wait = async |n: u8, more: &[&str]| {
        talk(n);
        settle(&mut db).await;
        let mut now = inbox(1);
        for old in &before {
            let place = now.iter().position(|a| a == old).unwrap();
            now.remove(place);
        }
        let [own, quote] = [
            format!("carol mention new{n}"),
            format!("bob quote quote{n}"),
        ];
        let mut all: Vec<String> = more.iter().map(|s| (*s).to_owned()).collect();
        all.extend([
            own,
            quote,
            "carol favourite other".into(),
            "carol reblog other".into(),
        ]);
        all.sort();
        assert_eq!(now, all);
        for post in [&root, &other] {
            act(post, "unfavourite", 3, 200);
            act(post, "unreblog", 3, 200);
        }
        let fresh = format!(
            "DELETE FROM fedis.notifications WHERE recipient_id={alice} AND id NOT IN (
                SELECT id FROM fedis.notifications WHERE recipient_id={alice} ORDER BY id LIMIT 2)"
        );
        sql(&mut db, &fresh).await;
    };
    wait(1, &[]).await;
    assert_eq!(act(&side, "unmute", 1, 200)["muted"], false);
    act(&side, "unmute", 1, 200);
    // The part below the deleted post ends together with the rest.
    assert_eq!(read(&second, 1, 200)["muted"], false);
    wait(
        2,
        &[
            "carol mention below2",
            "carol mention beside2",
            "carol favourite root",
            "carol reblog root",
        ],
    )
    .await;

    // The beginning of a remote conversation can arrive late.
    let middle = remote(&mut db, sam, "middle", &[]).await;
    let start = remote(&mut db, sam, "start", &[]).await;
    sql(
        &mut db,
        &format!("UPDATE fedis.posts SET reply_to_uri='https://peer.test/late' WHERE id={middle}"),
    )
    .await;
    act(&middle, "mute", 1, 200);
    sql(
        &mut db,
        &format!("UPDATE fedis.posts SET object_uri='https://peer.test/late' WHERE id={start}"),
    )
    .await;
    let state = || [&start, &middle].map(|post| read(post, 1, 200)["muted"] == true);
    assert_eq!(state(), [false, true]);
    act(&middle, "mute", 1, 200);
    assert_eq!(state(), [true, true]);
    act(&start, "unmute", 1, 200);
    assert_eq!(state(), [false, false]);
    // Two posts that answer each other still have an end.
    sql(
        &mut db,
        &format!("UPDATE fedis.posts SET reply_to_uri=(SELECT object_uri FROM fedis.posts WHERE id={middle}) WHERE id={start}"),
    )
    .await;
    act(&middle, "mute", 1, 200);
    assert_eq!(state(), [true, true]);
    act(&start, "unmute", 1, 200);
    assert_eq!(state(), [false, false]);
}

/// Somebody deletes a post in the middle while Alice changes the mute. Whoever
/// comes first, the answers below end up as she wants them.
#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn deletions_during_a_mute() {
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut db, _, [sam, _]) = world().await;
    defer_home(&mut db).await;
    let mut other = <sqlx::PgConnection as sqlx::Connection>::connect_with(&cluster.primary())
        .await
        .unwrap();
    let answer =
        |key, text: &str, parent: &str| publish(key, text, &format!("&in_reply_to_id={parent}"));
    let change = |post: &str, op: &str| {
        mutate("POST", &format!("{post}/{op}"), 1, "", &[200]);
    };
    for (n, (first, muting, from_below)) in [
        ("mute", false, false),
        ("mute", false, true),
        ("mute", true, true),
        ("delete", false, false),
        ("delete", false, true),
        ("delete", true, true),
    ]
    .into_iter()
    .enumerate()
    {
        let root = publish(1, &format!("root{n}"), "");
        let middle = answer(2, &format!("middle{n}"), &root);
        let below = answer(3, &format!("below{n}"), &middle);
        let muted = || read(&below, 1, 200)["muted"] == true;
        if !muting {
            change(&root, "mute");
            assert!(muted());
        }
        let post = if from_below { &below } else { &root };
        let mute = format!(
            "SELECT fedis.mute_thread(sha256('{:064x}'),{post},{muting})",
            1
        );
        let delete = format!(
            "SELECT count(*) FROM fedis.delete_status({middle},sha256('{:064x}'))",
            2
        );
        // The first one is done but not committed when the second one begins.
        sql(
            &mut db,
            &format!("BEGIN;{}", if first == "mute" { &mute } else { &delete }),
        )
        .await;
        let (verb, path, key) = match (first, muting) {
            ("mute", _) => ("DELETE", middle.clone(), 2),
            (_, true) => ("POST", format!("{post}/mute"), 1),
            _ => ("POST", format!("{post}/unmute"), 1),
        };
        let second = std::thread::spawn(move || mutate(verb, &path, key, "", &[200]));
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(400)
            && !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE wait_event_type='Lock')",
            )
            .fetch_one(&mut other)
            .await
            .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        sql(&mut db, "COMMIT").await;
        second.join().unwrap();
        assert_eq!(muted(), muting, "{first} first, {muting}, {from_below}");
        if muting {
            change(&below, "unmute");
        }
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM fedis.thread_mutes")
            .fetch_one(&mut other)
            .await
            .unwrap();
        // A mute that was there first covers the beginning as well.
        assert_eq!(left, 0, "{first} first, {muting}, {from_below}");
    }

    // Parts that were muted one by one belong together as soon as they meet.
    let mut parts = vec![];
    for text in ["top", "upper", "lower"] {
        parts.push(remote(&mut db, sam, text, &[]).await);
    }
    let connect = |n: usize| {
        format!(
            "UPDATE fedis.posts SET reply_to_uri=(SELECT object_uri FROM fedis.posts WHERE id={}) WHERE id={}",
            parts[n - 1],
            parts[n]
        )
    };
    let state = || [0, 1, 2].map(|n| read(&parts[n], 1, 200)["muted"] == true);
    let apart = format!("UPDATE fedis.posts SET reply_to_uri=NULL WHERE author_id={sam}");
    for end in 0..3 {
        for part in &parts {
            change(part, "mute");
        }
        for n in [1, 2] {
            sql(&mut db, &connect(n)).await;
        }
        change(&parts[end], "unmute");
        assert_eq!(state(), [false; 3], "{end}");
        sql(&mut db, &apart).await;
    }
    // One part is enough, also if the beginning itself was never muted.
    change(&parts[2], "mute");
    for n in [1, 2] {
        sql(&mut db, &connect(n)).await;
    }
    change(&parts[0], "unmute");
    assert_eq!(state(), [false; 3]);
    sql(&mut db, &apart).await;
    // They stay together after the post between them is gone, from both ends.
    let gone = format!(
        "UPDATE fedis.posts SET deleted_at=now(),version=version+1,url=NULL,published_at=NULL,
             received_at=NULL,edited_at=NULL,source_text=NULL,content_html=NULL,spoiler_text=NULL,
             sensitive=NULL,language=NULL,audience=NULL WHERE id={}",
        parts[1]
    );
    for part in &parts {
        change(part, "mute");
    }
    for n in [1, 2] {
        sql(&mut db, &connect(n)).await;
    }
    sql(&mut db, &gone).await;
    change(&parts[0], "unmute");
    assert_eq!(read(&parts[2], 1, 200)["muted"], false);

    // Alice mutes a conversation, a post in it goes, and then its beginning arrives.
    let root = publish(1, "root", "");
    let middle = answer(2, "middle", &root);
    let below = answer(3, "below", &middle);
    change(&root, "mute");
    mutate("POST", &format!("{root}/mute"), 2, "", &[200]);
    mutate("DELETE", &middle, 2, "", &[200]);
    let late = remote(&mut db, sam, "late", &[]).await;
    change(&late, "mute");
    let join = format!(
        "UPDATE fedis.posts SET reply_to_uri=(SELECT object_uri FROM fedis.posts WHERE id={late}) WHERE id={root}"
    );
    sql(&mut db, &join).await;
    let state = || [&late, &root, &below].map(|post| read(post, 1, 200)["muted"] == true);
    assert_eq!(state(), [true; 3]);
    change(&below, "unmute");
    assert_eq!(state(), [false; 3]);
    // Bob still has both parts under one number. For Alice they are two by now.
    change(&root, "mute");
    change(&below, "mute");
    change(&root, "unmute");
    assert_eq!(state(), [false, false, true]);
    assert_eq!(read(&below, 2, 200)["muted"], true);
}
