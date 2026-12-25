//! Commands that take something back, the choice of alerts and the lists of
//! people around the acting profile
use super::*;
use serde_json::{Value, json};

const REMOTE: &str = "https://peer.test/users/sam";
const LOCAL: &str = "https://one.test/users/alice";

fn act(path: &str, media: &str, body: &str, key: u8) -> (u16, Value) {
    let response = post_with_headers(
        path,
        media,
        body,
        &format!("Authorization: Bearer {key:064x}\r\n"),
    );
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(headers.contains("cache-control: no-store"), "{headers}");
    (
        headers[9..12].parse().unwrap(),
        serde_json::from_str(body).unwrap(),
    )
}

/// Every answer is what a read says as well, plus the two request numbers.
fn command(peer: i64, op: &str, key: u8, status: u16) -> Value {
    let path = format!("/api/v1/accounts/{peer}/{op}");
    let (code, mut answer) = act(&path, "application/json", "{}", key);
    assert_eq!(code, status, "{path} {answer}");
    if status == 200 {
        let full = answer.clone();
        for (state, number) in [
            ("requested", "request_id"),
            ("requested_by", "requested_by_id"),
        ] {
            let number = answer.as_object_mut().unwrap().remove(number).unwrap();
            assert_eq!(answer[state] == true, number.is_string(), "{full}");
        }
        let read = format!("/api/v1/accounts/relationships?id={peer}&with_suspended=true");
        assert_eq!(feed(&read, key, 200).1, json!([answer]));
        return full;
    }
    answer
}

async fn sql(admin: &mut sqlx::PgConnection, script: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(script.to_owned()))
        .execute(admin)
        .await
        .unwrap();
}

/// Following and leaving quickly can meet the job that writes the alert, until
/// M12-11a settles the order of their locks.
async fn defer_follows(admin: &mut sqlx::PgConnection) {
    sql(
        admin,
        "CREATE FUNCTION public.defer_follows() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN NEW.run_at := now()+interval '1 day'; RETURN NEW; END $$;
         CREATE TRIGGER defer_follows BEFORE INSERT ON fedis.jobs FOR EACH ROW
         WHEN (NEW.kind IN ('follow','follow_request')) EXECUTE FUNCTION public.defer_follows()",
    )
    .await;
}

/// Give a key both a write and a read scope.
async fn scopes(admin: &mut sqlx::PgConnection, key: u8, list: &str) {
    sql(
        admin,
        &format!(
            "UPDATE fedis.user_tokens SET scopes=string_to_array('{list}',' ')
             WHERE token_digest=sha256('{key:064x}')"
        ),
    )
    .await
}

fn names(page: &Value) -> Vec<&str> {
    page.as_array()
        .unwrap()
        .iter()
        .map(|person| person["acct"].as_str().unwrap())
        .collect()
}

fn link(headers: &str, rel: &str) -> String {
    let line = headers.lines().find(|l| l.starts_with("link: ")).unwrap();
    let end = line.find(&format!(">; rel=\"{rel}\"")).unwrap();
    let start = line[..end].rfind("https://one.test").unwrap();
    line[start + "https://one.test".len()..end].to_owned()
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn relationship_commands() {
    use status_http::{read, send};
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol]) = local_accounts().await;
    defer_home(&mut db).await;
    defer_follows(&mut db).await;
    for (account, key) in [(alice, 1), (bob, 2), (carol, 3)] {
        grant(&mut db, account, key, "read").await;
        scopes(&mut db, key, "read write").await;
    }
    for (key, scope) in [
        (4, "read"),
        (5, "write:follows"),
        (6, "write:blocks"),
        (7, "follow"),
    ] {
        grant(&mut db, alice, key, scope).await;
    }

    // Scopes and unknown people
    for (op, wrong) in [("unblock", 5), ("remove_from_followers", 6)] {
        let path = format!("/api/v1/accounts/{bob}/{op}");
        assert_eq!(act(&path, "text/plain", "", 0).0, 401);
        for key in [4, wrong] {
            assert_eq!(act(&path, "text/plain", "", key).0, 403);
        }
        assert_eq!(act(&path, "text/plain", "", 11 - wrong).0, 200);
        command(bob, op, 7, 200);
        command(alice, op, 1, 403);
        command(404, op, 1, 404);
    }

    // Undoing a block leaves both follows ended and their numbers spent.
    assert_eq!(command(alice, "follow", 2, 200)["request_id"], "1");
    sql(&mut db, "UPDATE fedis.local_follows SET active=true").await;
    assert_eq!(command(bob, "follow", 1, 200)["followed_by"], true);
    let nothing = command(carol, "unblock", 1, 200);
    let blocked = command(bob, "block", 1, 200);
    assert_eq!(blocked["blocking"], true);
    assert_eq!(command(alice, "unblock", 2, 200)["blocked_by"], true);
    command(alice, "follow", 2, 404);
    let mut open = command(bob, "unblock", 1, 200);
    open["id"] = nothing["id"].clone();
    assert_eq!(open, nothing);
    assert_eq!(command(bob, "unblock", 1, 200)["blocking"], false);
    let (approve, reject) = (
        format!("/api/v1/follow_requests/{bob}/authorize"),
        format!("/api/v1/follow_requests/{bob}/reject"),
    );
    assert_eq!(act(&approve, "text/plain", "", 1).0, 404);
    // Each side only undoes its own block.
    command(bob, "block", 1, 200);
    command(alice, "block", 2, 200);
    assert_eq!(command(bob, "unblock", 1, 200)["blocked_by"], true);
    command(bob, "follow", 1, 404);
    assert_eq!(command(alice, "unblock", 2, 200)["blocked_by"], false);

    // A follower loses access at once. A request keeps waiting for its answer.
    assert_eq!(command(alice, "follow", 2, 200)["request_id"], "2");
    let kept = command(bob, "remove_from_followers", 1, 200);
    assert_eq!(kept["requested_by_id"], "2");
    let approve = format!("{approve}?request_id=2");
    assert_eq!(act(&approve, "text/plain", "", 1).0, 200);
    command(bob, "follow", 1, 200);
    let post = send(
        "/api/v1/statuses",
        1,
        "status=for+followers&visibility=private",
        "post",
    );
    let post = post["id"].as_str().unwrap();
    read(post, 2, 200);
    let statuses = format!("/api/v1/accounts/{alice}/statuses");
    assert_eq!(feed(&statuses, 2, 200).1[0]["id"], post);
    let removed = command(bob, "remove_from_followers", 1, 200);
    assert_eq!(removed["followed_by"], false);
    assert_eq!(removed["following"], true);
    read(post, 2, 404);
    assert_eq!(feed(&statuses, 2, 200).1, json!([]));
    assert_eq!(
        feed(&format!("/api/v1/accounts/{alice}"), 3, 200).1["followers_count"],
        0
    );
    command(bob, "remove_from_followers", 1, 200);
    assert_eq!(act(&approve, "text/plain", "", 1).0, 404);
    assert_eq!(act(&reject, "text/plain", "", 1).0, 404);

    // Both decisions can still be taken back after a suspension. Other blocks
    // stay.
    command(carol, "block", 1, 200);
    command(bob, "block", 1, 200);
    command(bob, "unblock", 1, 200);
    assert_eq!(names(&feed("/api/v1/blocks", 1, 200).1), ["carol"]);
    let hold = format!("UPDATE fedis.accounts SET suspended=true WHERE id={carol}");
    sql(&mut db, &hold).await;
    command(carol, "block", 1, 404);
    command(carol, "remove_from_followers", 1, 200);
    assert_eq!(command(carol, "unblock", 1, 200)["blocking"], false);

    // A member needs the permission, not only the scope.
    for (action, op) in [
        ("manage_blocks", "unblock"),
        ("manage_follows", "remove_from_followers"),
    ] {
        sql(
            &mut db,
            &format!(
                "INSERT INTO fedis.membership_permissions
                 SELECT id,'{action}',false FROM fedis.account_memberships WHERE account_id={alice}"
            ),
        )
        .await;
        let key = if op == "unblock" { 10 } else { 11 };
        grant(&mut db, alice, key, "write").await;
        assert_eq!(
            act(&format!("/api/v1/accounts/{bob}/{op}"), "", "", key).0,
            403
        );
    }
    support::check_counts(&mut db).await;
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn alerts_on_follow() {
    use status_http::send;
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, _]) = local_accounts().await;
    defer_follows(&mut db).await;
    for (account, key) in [(alice, 1), (bob, 2)] {
        grant(&mut db, account, key, "read").await;
        scopes(&mut db, key, "read write").await;
    }
    let follow = |media: &str, query: &str, body: &str| {
        let path = format!("/api/v1/accounts/{alice}/follow{query}");
        let (code, answer) = act(&path, media, body, 2);
        (code, answer["notifying"].clone())
    };
    let (form, data) = ("application/x-www-form-urlencoded", "application/json");
    let (on, off) = ((200, json!(true)), (200, json!(false)));
    for (media, query, body) in [
        (data, "", r#"{"notify":1}"#),
        (data, "", r#"{"notify":true,"notify":false}"#),
        (data, "", "notify"),
        (form, "", "notify=maybe"),
        (form, "?notify=true", "notify=true"),
    ] {
        assert_eq!(follow(media, query, body).0, 400, "{body}");
    }
    // Nobody is told about anything without asking. A request remembers it.
    for (media, query, body, expected) in [
        ("", "", "", &off),
        (data, "", r#"{"notify":true,"reblogs":true}"#, &on),
        (data, "", r#"{"reblogs":true}"#, &on),
        (data, "", r#"{"notify":null}"#, &on),
        (data, "", "", &on),
        (form, "", "notify=0", &off),
        (form, "", "reblogs=true&notify=1", &on),
        ("", "?notify=false", "", &off),
        (
            "Application/JSON; charset=utf-8",
            "",
            r#"{"notify":"true"}"#,
            &on,
        ),
    ] {
        assert_eq!(&follow(media, query, body), expected, "{query} {body}");
    }
    let approve = format!("/api/v1/follow_requests/{bob}/authorize");
    assert_eq!(act(&approve, "", "", 1).0, 200);
    assert_eq!(command(alice, "follow", 2, 200)["notifying"], true);

    let told = async || {
        let post = |text: &str| {
            send(
                "/api/v1/statuses",
                1,
                &format!("status={text}&visibility=public"),
                text,
            )["id"]
                .clone()
        };
        let first = post("first");
        let inbox = "/api/v1/notifications?types[]=status";
        tokio::time::timeout(LIMIT, async {
            while feed(inbox, 2, 200).1[0]["status"]["id"] != first {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("no alert about the first post");
        assert_eq!(follow(form, "", "notify=false"), off);
        post("second");
        assert_eq!(follow(form, "", "notify=true"), on);
        let third = post("third");
        tokio::time::timeout(LIMIT, async {
            while feed(inbox, 2, 200).1[0]["status"]["id"] != third {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("no alert about the third post");
        feed(inbox, 2, 200).1.as_array().unwrap().len()
    };
    assert_eq!(told().await, 2);
    command(alice, "unfollow", 2, 200);
    assert_eq!(command(alice, "follow", 2, 200)["notifying"], false);
    command(alice, "unfollow", 2, 200);
    assert_eq!(follow(data, "", r#"{"notify":true}"#), on);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn people_lists() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol]) = local_accounts().await;
    defer_home(&mut db).await;
    defer_follows(&mut db).await;
    grant(&mut db, alice, 1, "read").await;
    scopes(&mut db, 1, "read write").await;
    grant(&mut db, bob, 2, "read").await;
    scopes(&mut db, 2, "read write").await;
    for (key, scope) in [
        (3, "read:accounts"),
        (4, "read:blocks"),
        (5, "follow"),
        (6, "read:follows"),
    ] {
        grant(&mut db, alice, key, scope).await;
    }
    // Ten people on each list. Their IDs run against the order of arrival.
    // `follow_pages` starts above the first key.
    sql(
        &mut db,
        &format!(
            "ALTER TABLE fedis.local_follows ALTER page_id RESTART WITH 10;
             ALTER TABLE fedis.local_blocks ALTER page_id RESTART WITH 10;
             INSERT INTO fedis.account_ids(id,actor_uri) SELECT 90000-n,'https://one.test/users/p'||n
                FROM generate_series(1,30) n;
             INSERT INTO fedis.accounts(id,kind,username) SELECT 90000-n,'local','p'||n
                FROM generate_series(1,30) n;
             INSERT INTO fedis.local_follows(follower,followed,active)
                SELECT 90000-n,{alice},n<>3 FROM generate_series(1,10) n;
             INSERT INTO fedis.local_follows(follower,followed,active)
                SELECT {alice},90000-n,n<>13 FROM generate_series(11,20) n;
             INSERT INTO fedis.local_blocks(blocker,blocked)
                SELECT {alice},90000-n FROM generate_series(21,30) n;"
        ),
    )
    .await;
    let followers = format!("/api/v1/accounts/{alice}/followers");
    let following = format!("/api/v1/accounts/{alice}/following");
    let blocks = "/api/v1/blocks".to_owned();
    let people = |range: &mut dyn Iterator<Item = u8>| -> Vec<String> {
        range.map(|n| format!("p{n}")).collect()
    };
    for (path, all) in [
        (&followers, people(&mut (1..=10).rev().filter(|n| *n != 3))),
        (
            &following,
            people(&mut (11..=20).rev().filter(|n| *n != 13)),
        ),
        (&blocks, people(&mut (21..=30).rev())),
    ] {
        assert_eq!(names(&feed(path, 1, 200).1), all);
        for newer in [false, true] {
            let pages = follow_pages(&format!("{path}?limit=4"), 1, newer);
            assert_eq!(names(&json!(pages)), all, "{path} {newer}");
        }
        feed(&format!("{path}?limit=41"), 1, 400);
        feed(&format!("{path}?max_id=x"), 1, 400);
    }
    // The entries are ordinary public profiles.
    let card = feed(&blocks, 1, 200).1[0].clone();
    assert_eq!(
        card,
        feed(&format!("/api/v1/accounts/{}", 90000 - 30), 0, 200).1
    );

    // A request joins the followers when it is accepted.
    let wait = |n: i64| format!("/api/v1/follow_requests/{}/authorize", 90000 - n);
    sql(
        &mut db,
        &format!(
            "INSERT INTO fedis.local_follow_versions(follower,followed,generation)
             VALUES (90000-3,{alice},1)"
        ),
    )
    .await;
    let (headers, _) = feed(&format!("{followers}?limit=2"), 1, 200);
    let newer = link(&headers, "prev");
    assert_eq!(feed(&newer, 1, 200).1, json!([]));
    assert_eq!(act(&wait(3), "", "", 1).0, 200);
    assert_eq!(names(&feed(&newer, 1, 200).1), ["p3"]);
    assert_eq!(
        names(&feed(&format!("{followers}?limit=2"), 1, 200).1),
        ["p3", "p10"]
    );

    // Cursors survive the entry they name. A suspended person is left out.
    for (path, op, [first, second, third, fourth]) in [
        (&followers, "remove_from_followers", [3, 10, 9, 8]),
        (&following, "unfollow", [20, 19, 18, 17]),
        (&blocks, "unblock", [30, 29, 28, 27]),
    ] {
        let (headers, page) = feed(&format!("{path}?limit=2"), 1, 200);
        assert_eq!(names(&page), [format!("p{first}"), format!("p{second}")]);
        let (older, newer) = (link(&headers, "next"), link(&headers, "prev"));
        command(90000 - second, op, 1, 200);
        command(90000 - first, op, 1, 200);
        assert_eq!(names(&feed(&older, 1, 200).1)[0], format!("p{third}"));
        assert_eq!(feed(&newer, 1, 200).1, json!([]));
        assert_eq!(names(&feed(path, 1, 200).1)[0], format!("p{third}"));
        let hold = |state: bool| {
            format!(
                "UPDATE fedis.accounts SET suspended={state} WHERE id={}",
                90000 - third
            )
        };
        sql(&mut db, &hold(true)).await;
        let one = format!("{path}?limit=1");
        assert_eq!(names(&feed(&one, 1, 200).1), [format!("p{fourth}")]);
        sql(&mut db, &hold(false)).await;
        assert_eq!(names(&feed(&one, 1, 200).1), [format!("p{third}")]);
    }

    // Scopes follow the reference.
    for (path, allowed) in [
        (&followers, vec![1, 3]),
        (&following, vec![1, 3]),
        (&blocks, vec![1, 4, 5]),
    ] {
        for key in [1, 3, 4, 5, 6] {
            let code = if allowed.contains(&key) { 200 } else { 403 };
            feed(path, key, code);
        }
    }
    feed(&blocks, 0, 401);

    // Nobody learns anything about the lists of somebody else.
    sql(
        &mut db,
        &format!(
            "INSERT INTO fedis.local_follows(follower,followed,active)
             VALUES ({bob},{carol},true),({carol},{bob},true),({alice},{bob},true),({bob},{alice},true)"
        ),
    )
    .await;
    for list in ["followers", "following"] {
        let path = |id: i64| format!("/api/v1/accounts/{id}/{list}");
        for (id, key) in [(bob, 0), (bob, 1), (carol, 1), (alice, 2), (alice, 0)] {
            let (headers, page) = feed(&path(id), key, 200);
            assert_eq!(page, json!([]), "{id} {key}");
            assert!(!headers.contains("link: "));
        }
        assert_eq!(feed(&path(bob), 2, 200).1.as_array().unwrap().len(), 2);
        feed(&path(404), 1, 404);
        feed(&path(404), 0, 404);
        feed("/api/v1/accounts/x/followers", 1, 404);
    }
    assert_eq!(feed(&blocks, 2, 200).1, json!([]));
    command(alice, "block", 2, 200);
    feed(&format!("/api/v1/accounts/{bob}/followers"), 1, 404);
    assert_eq!(names(&feed(&blocks, 2, 200).1), ["alice"]);

    // Reading a list takes the permission to change it.
    for (action, denied) in [
        ("manage_blocks", vec![&blocks]),
        ("manage_follows", vec![&blocks, &followers, &following]),
    ] {
        sql(
            &mut db,
            &format!(
                "INSERT INTO fedis.membership_permissions
                 SELECT id,'{action}',false FROM fedis.account_memberships WHERE account_id={alice}"
            ),
        )
        .await;
        let key = if action == "manage_blocks" { 7 } else { 8 };
        grant(&mut db, alice, key, "read").await;
        for path in [&blocks, &followers, &following] {
            feed(path, key, if denied.contains(&path) { 403 } else { 200 });
        }
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn unblock_races() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, _]) = local_accounts().await;
    defer_home(&mut db).await;
    defer_follows(&mut db).await;
    for (account, key) in [(alice, 1), (bob, 2)] {
        grant(&mut db, account, key, "follow").await;
    }
    let follow = format!("/api/v1/accounts/{alice}/follow");
    let own = |op: &str| format!("/api/v1/accounts/{bob}/{op}");
    // Whoever wins, the earlier follow and its request stay ended. Only a new
    // request may exist afterwards, and never next to a block.
    for round in 1..=12 {
        let old = act(&follow, "", "", 2).1["request_id"].clone();
        let old: i64 = old.as_str().unwrap().parse().unwrap();
        let approve = format!("/api/v1/follow_requests/{bob}/authorize?request_id={old}");
        if round % 2 == 0 {
            assert_eq!(act(&approve, "", "", 1).0, 200);
        }
        assert_eq!(act(&own("block"), "", "", 1).0, 200);
        let block = own("block");
        let rival = [&follow, &approve, &block][round % 3];
        let key = if round % 3 == 0 { 2 } else { 1 };
        let ((code, answer), (freed, undone)) = std::thread::scope(|s| {
            let other = s.spawn(|| act(rival, "", "", key));
            let undone = act(&own("unblock"), "", "", 1);
            (other.join().unwrap(), undone)
        });
        assert_eq!(freed, 200, "{undone}");
        assert_eq!(undone["followed_by"], false);
        match round % 3 {
            0 => assert!(code == 200 || code == 404, "{answer}"),
            1 => assert_eq!(code, 404, "{answer}"),
            _ => assert_eq!((code, &answer["blocking"]), (200, &json!(true))),
        }
        let state: (bool, Option<bool>, i64) = sqlx::query_as(
            "SELECT EXISTS(SELECT FROM fedis.local_blocks),
                (SELECT active FROM fedis.local_follows),
                (SELECT generation FROM fedis.local_follow_versions)",
        )
        .fetch_one(&mut db)
        .await
        .unwrap();
        let fresh = round % 3 == 0 && code == 200;
        assert_eq!(state.1, fresh.then_some(false));
        assert_eq!(state.2, old + i64::from(fresh));
        assert!(!state.0 || round % 3 == 2);
        assert_eq!(act(&own("block"), "", "", 1).0, 200);
        assert_eq!(act(&own("unblock"), "", "", 1).0, 200);
    }
    support::check_counts(&mut db).await;
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn removed_remote_followers() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, _, _]) = local_accounts().await;
    defer_follows(&mut db).await;
    grant(&mut db, alice, 1, "read").await;
    scopes(&mut db, 1, "read write").await;
    let peer: i64 = sqlx::query_scalar(
        "SELECT fedis.cache_actor($1,'sam','peer.test','key','pem',$1 || '/inbox',NULL)",
    )
    .bind(REMOTE)
    .fetch_one(&mut db)
    .await
    .unwrap();
    let follow = |n: i32| json!({"id":format!("{REMOTE}#f{n}"),"actor":REMOTE,"type":"Follow","object":LOCAL});
    async fn receive(db: &mut sqlx::PgConnection, doc: &Value) {
        let recorded: bool = sqlx::query_scalar(
            "WITH work AS (INSERT INTO fedis.inbox(sender,key_id,target,body)
                VALUES($1,'key',$2,$3) RETURNING id)
             SELECT id IS NOT NULL FROM work",
        )
        .bind(REMOTE)
        .bind(format!("{LOCAL}/inbox"))
        .bind(doc.to_string().as_bytes())
        .fetch_one(&mut *db)
        .await
        .unwrap();
        assert!(recorded);
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT fedis.record_follow(max(id)) FROM fedis.inbox")
                .fetch_one(db)
                .await
                .unwrap()
        );
    }
    let approve = |n: i32| {
        let path = format!("/api/v1/follow_requests/{peer}/authorize?request_id={n}");
        assert_eq!(act(&path, "", "", 1).0, 200);
    };
    let followers = format!("/api/v1/accounts/{alice}/followers");

    receive(&mut db, &follow(1)).await;
    approve(1);
    let accept = deliver(&mut db).await;
    assert_eq!(accept["type"], "Accept");
    assert_eq!(names(&feed(&followers, 1, 200).1), ["sam@peer.test"]);
    let removed = command(peer, "remove_from_followers", 1, 200);
    assert_eq!(removed["followed_by"], false);
    assert_eq!(feed(&followers, 1, 200).1, json!([]));
    command(peer, "remove_from_followers", 1, 200);
    let mut reject = deliver(&mut db).await;
    assert_eq!(reject["type"], "Reject");
    assert_ne!(reject["id"], accept["id"]);
    // Everything else is what the Accept said about the same follow.
    reject["type"] = accept["type"].clone();
    reject["id"] = accept["id"].clone();
    assert_eq!(reject, accept);
    let idle = async |db: &mut sqlx::PgConnection| {
        sqlx::query_scalar::<_, bool>(
            "SELECT NOT EXISTS(SELECT FROM fedis.deliveries WHERE outcome='pending')",
        )
        .fetch_one(db)
        .await
        .unwrap()
    };
    assert!(idle(&mut db).await);

    // An Accept that is still waiting goes nowhere. A request stays.
    receive(&mut db, &follow(2)).await;
    command(peer, "remove_from_followers", 1, 200);
    assert!(idle(&mut db).await);
    approve(2);
    command(peer, "remove_from_followers", 1, 200);
    assert!(deliver(&mut db).await.is_null());
    let reject = deliver(&mut db).await;
    assert_eq!(
        (&reject["type"], &reject["object"]),
        (&json!("Reject"), &follow(2))
    );

    // A block ends a follow and a request the same way, even though it stands.
    for (n, accepted) in [(3, true), (4, false)] {
        receive(&mut db, &follow(n)).await;
        if accepted {
            approve(n);
            assert_eq!(deliver(&mut db).await["type"], "Accept");
        }
        command(peer, "block", 1, 200);
        let reject = deliver(&mut db).await;
        assert_eq!(
            (&reject["type"], &reject["object"]),
            (&json!("Reject"), &follow(n))
        );
        assert_eq!(command(peer, "unblock", 1, 200)["followed_by"], false);
        assert!(idle(&mut db).await);
    }

    // A late Reject must not end a newer follow. Nothing goes to a suspended
    // server, but the follower is gone.
    receive(&mut db, &follow(5)).await;
    approve(5);
    deliver(&mut db).await;
    command(peer, "remove_from_followers", 1, 200);
    receive(&mut db, &follow(6)).await;
    assert!(deliver(&mut db).await.is_null());
    approve(6);
    assert_eq!(deliver(&mut db).await["object"], follow(6));
    let hold = format!("UPDATE fedis.accounts SET suspended=true WHERE id={peer}");
    sql(&mut db, &hold).await;
    assert_eq!(
        command(peer, "remove_from_followers", 1, 200)["followed_by"],
        false
    );
    assert!(deliver(&mut db).await.is_null());
    support::check_counts(&mut db).await;
}
