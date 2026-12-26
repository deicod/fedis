//! One list: its settings, what they do to its posts and to home, and its end
use super::{
    mutes::{publish, remote, world},
    relationships::{act, link, names, scopes, sql},
    status_http::send,
    *,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::{connect_async, tungstenite::Message};

const LISTS: &str = "/api/v1/lists";

fn create(title: &str, more: &str) -> String {
    let body = format!("title={title}{more}");
    let list = send(LISTS, 1, &body, title);
    format!("{LISTS}/{}", list["id"].as_str().unwrap())
}

fn call(method: &str, path: &str, key: u8, body: &str) -> (u16, Value) {
    let media = match body.starts_with(['{', '[']) {
        true => "application/json",
        false => "application/x-www-form-urlencoded",
    };
    let headers = match key {
        0 => String::new(),
        _ => format!("Authorization: Bearer {key:064x}\r\n"),
    };
    let answer = request_with_body(method, path, media, body, &headers);
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    assert!(head.contains("cache-control: no-store"), "{head}");
    (
        head[9..12].parse().unwrap(),
        serde_json::from_str(body).unwrap(),
    )
}

fn add(list: &str, people: &[i64]) {
    let ids: Vec<_> = people.iter().map(i64::to_string).collect();
    let body = json!({"account_ids": ids}).to_string();
    let path = format!("{list}/accounts");
    assert_eq!(
        act(&path, "application/json", &body, 1),
        (200, json!({})),
        "{path}"
    );
}

/// The IDs on a page. Home answers 206 while the worker still prepares it.
fn ids(path: &str, key: u8) -> Vec<String> {
    let (code, page) = call("GET", path, key, "");
    assert!([200, 206].contains(&code), "{path} {page}");
    let posts = page.as_array().unwrap().iter();
    posts
        .map(|post| post["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn one_list() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol], _) = world().await;
    for (key, scope) in [
        (5, "write"),
        (6, "read"),
        (7, "read:statuses write:follows"),
    ] {
        grant(&mut db, alice, key, "read").await;
        scopes(&mut db, key, scope).await;
    }
    let list = create("Friends", "");
    let other = create("Quiet", "&exclusive=true&replies_policy=none");
    let state = |title: &str, exclusive: bool, policy: &str| {
        let id = list.rsplit('/').next().unwrap();
        json!({"id":id,"title":title,"exclusive":exclusive,"replies_policy":policy})
    };
    let quiet = call("GET", &other, 1, "").1;
    assert_eq!(
        (
            &quiet["title"],
            &quiet["exclusive"],
            &quiet["replies_policy"]
        ),
        (&json!("Quiet"), &json!(true), &json!("none"))
    );
    for key in [1, 6] {
        assert_eq!(
            call("GET", &list, key, ""),
            (200, state("Friends", false, "list"))
        );
    }

    // Everything that a request leaves out stays as it is.
    for (key, body, expected) in [
        (1, "title=Caf%C3%A9", state("Café", false, "list")),
        (1, "exclusive=1", state("Café", true, "list")),
        (1, "exclusive=0", state("Café", false, "list")),
        (5, r#"{"exclusive":true}"#, state("Café", true, "list")),
        (
            1,
            "replies_policy=followed",
            state("Café", true, "followed"),
        ),
        (1, "{}", state("Café", true, "followed")),
        (1, "", state("Café", true, "followed")),
        (
            1,
            r#"{"title":"B","exclusive":false,"replies_policy":"none"}"#,
            state("B", false, "none"),
        ),
    ] {
        assert_eq!(call("PUT", &list, key, body), (200, expected.clone()));
        assert_eq!(call("GET", &list, 1, ""), (200, expected));
    }
    let long = format!("title={}", "é".repeat(101));
    for body in [
        "title=",
        "title=%20%20",
        "title=a%00",
        &long,
        "replies_policy=all",
        "exclusive=maybe",
        "title=a&title=b",
        "owner_id=1",
        r#"{"title":null}"#,
        r#"{"exclusive":"yes"}"#,
        "[]",
        "{",
    ] {
        assert_eq!(call("PUT", &list, 1, body).0, 422, "{body}");
    }
    assert_eq!(call("GET", &list, 1, "").1, state("B", false, "none"));

    // Nobody else learns that a list exists, let alone changes it.
    add(&list, &[bob, carol]);
    add(&other, &[bob]);
    for (key, expected) in [(0, 401), (99, 401), (7, 403), (2, 404)] {
        for (method, body) in [("GET", ""), ("PUT", "title=Mine"), ("DELETE", "")] {
            assert_eq!(call(method, &list, key, body).0, expected, "{method} {key}");
        }
    }
    assert_eq!(call("GET", &list, 5, "").0, 403);
    for method in ["PUT", "DELETE"] {
        assert_eq!(call(method, &list, 6, "").0, 403);
    }
    for id in [
        "0",
        "007",
        "x",
        "-1",
        "9223372036854775807",
        "9223372036854775808",
    ] {
        for method in ["GET", "PUT", "DELETE"] {
            let path = format!("{LISTS}/{id}");
            assert_eq!(call(method, &path, 1, "").0, 404, "{method} {id}");
        }
    }
    // Without this permission a member can only read. A change of it ends all tokens.
    sql(
        &mut db,
        &format!(
            "INSERT INTO fedis.membership_permissions(membership_id,permission,allowed)
             SELECT id,'manage_follows',false FROM fedis.account_memberships WHERE account_id={alice}"
        ),
    )
    .await;
    grant(&mut db, alice, 8, "read").await;
    scopes(&mut db, 8, "read write").await;
    assert_eq!(call("GET", &list, 8, "").0, 200);
    for method in ["PUT", "DELETE"] {
        assert_eq!(call(method, &list, 8, "").0, 403, "{method}");
    }
    sql(&mut db, "DELETE FROM fedis.membership_permissions").await;
    grant(&mut db, alice, 9, "read").await;
    scopes(&mut db, 9, "read write").await;
    assert_eq!(call("GET", &list, 9, "").1, state("B", false, "none"));

    // The end of a list takes its members along, but no follow and no other list.
    let members = format!("{list}/accounts");
    let timeline = list.replace("lists", "timelines/list");
    assert_eq!(names(&feed(&members, 9, 200).1), ["carol", "bob"]);
    assert_eq!(call("DELETE", &list, 9, ""), (200, json!({})));
    for path in [&list, &members, &timeline] {
        assert_eq!(call("GET", path, 9, "").0, 404, "{path}");
    }
    for method in ["PUT", "DELETE"] {
        assert_eq!(call(method, &list, 9, "").0, 404);
    }
    assert_eq!(feed(LISTS, 9, 200).1, json!([quiet]));
    assert_eq!(
        names(&feed(&format!("{other}/accounts"), 9, 200).1),
        ["bob"]
    );
    let follows = format!("/api/v1/accounts/relationships?id[]={bob}&id[]={carol}");
    for relation in feed(&follows, 9, 200).1.as_array().unwrap() {
        assert_eq!(relation["following"], true);
    }
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM fedis.list_members")
        .fetch_one(&mut db)
        .await
        .unwrap();
    assert_eq!(left, 1);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn settings_of_a_list() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol], [sam, pat]) = world().await;
    let list = create("Friends", "");
    let timeline = list.replace("lists", "timelines/list");
    add(&list, &[bob, sam]);
    let reply = |key, text: &str, to: &str| publish(key, text, &format!("&in_reply_to_id={to}"));
    let plain = publish(2, "plain", "");
    // Carol is followed, but on no list. Pat is a stranger to Alice.
    let followed = publish(3, "followed", "");
    let stranger = remote(&mut db, pat, "stranger", &[]).await;
    let to_member = reply(2, "to-member", &plain);
    let to_followed = reply(2, "to-followed", &followed);
    let to_stranger = reply(2, "to-stranger", &stranger);
    let distant = remote(&mut db, sam, "distant", &[]).await;
    let everybody = [&plain, &to_member, &to_followed, &to_stranger, &distant];
    for (policy, replies) in [
        ("list", vec![&to_member]),
        ("followed", vec![&to_member, &to_followed]),
        ("none", vec![]),
    ] {
        let body = format!("replies_policy={policy}");
        assert_eq!(call("PUT", &list, 1, &body).0, 200);
        let expected: Vec<_> = everybody
            .into_iter()
            .filter(|id| [&plain, &distant].contains(id) || replies.contains(id))
            .rev()
            .cloned()
            .collect();
        assert_eq!(ids(&timeline, 1), expected, "{policy}");
    }

    // An exclusive list takes its members out of home and nowhere else.
    let public = "/api/v1/timelines/public";
    let home = || ids("/api/v1/timelines/home?limit=40", 1);
    let before = home();
    assert!(before.contains(&plain) && before.contains(&distant));
    let everywhere = ids(public, 1);
    assert_eq!(call("PUT", &list, 1, "exclusive=true").0, 200);
    let without: Vec<_> = home();
    assert!(without.contains(&followed));
    for id in everybody {
        assert!(!without.contains(id));
    }
    assert_eq!(ids(public, 1), everywhere);
    assert_eq!(ids(&timeline, 1), [distant.clone(), plain.clone()]);
    assert_eq!(call("PUT", &list, 1, "exclusive=false").0, 200);
    assert_eq!(home(), before);
    // So does the end of an exclusive list.
    assert_eq!(call("PUT", &list, 1, "exclusive=true").0, 200);
    let second = create("Second", "");
    add(&second, &[bob]);
    assert_eq!(call("DELETE", &list, 1, "").0, 200);
    assert_eq!(home(), before);

    // Only followers find limited people on public pages. Lists hold followers.
    let list = second.replace("lists", "timelines/list");
    let [local, remote] = ["?local=true", "?remote=true"].map(|part| format!("{public}{part}"));
    sql(
        &mut db,
        &format!(
            "INSERT INTO fedis.account_decisions(account_id,actor_id,action,reason)
             SELECT unnest(ARRAY[{bob},{pat}]),{alice},'silence','test'"
        ),
    )
    .await;
    for (path, id, member, other, visitor) in [
        (public, &plain, true, false, false),
        (&*local, &plain, true, false, false),
        (public, &stranger, false, false, false),
        (&*remote, &stranger, false, false, false),
        (public, &distant, true, true, true),
        (&*remote, &distant, true, true, true),
        (public, &followed, true, true, true),
        (&*local, &followed, true, true, true),
        (&*local, &distant, false, false, false),
        (&*remote, &followed, false, false, false),
    ] {
        for (key, expected) in [(1, member), (3, other), (0, visitor)] {
            assert_eq!(ids(path, key).contains(id), expected, "{path} {id} {key}");
        }
    }
    assert!(ids(&list, 1).contains(&plain));
    // Whoever is blocked leaves all of them, in both directions.
    send(&format!("/api/v1/accounts/{bob}/block"), 1, "", "block");
    for path in [public, &*local, &list] {
        assert!(!ids(path, 1).contains(&plain), "{path}");
    }
    assert!(!ids(public, 2).iter().any(|id| *id == publish(1, "own", "")));
    assert_eq!(feed(&format!("{second}/accounts"), 1, 200).1, json!([]));
    send(&format!("/api/v1/accounts/{carol}/block"), 1, "", "carol");
    assert!(!ids(public, 1).contains(&followed));
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn hundred_members() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, ..], _) = world().await;
    let list = create("Crowd", "");
    sql(
        &mut db,
        "SELECT fedis.provision_owner('p'||n||'@one.test','p'||n,sha256(('p'||n)::bytea))
         FROM generate_series(1,100) n;
         UPDATE fedis.users SET state='active',handoff_digest=NULL,handoff_expires_at=NULL",
    )
    .await;
    let people: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM fedis.accounts WHERE username ~ '^p[0-9]+$' ORDER BY substr(username,2)::int",
    )
    .fetch_all(&mut db)
    .await
    .unwrap();
    assert_eq!(people.len(), 100);
    sqlx::query(
        "INSERT INTO fedis.local_follows(follower,followed,active) SELECT $1,unnest($2::bigint[]),true",
    )
    .bind(alice)
    .bind(&people)
    .execute(&mut db)
    .await
    .unwrap();
    for some in people.chunks(64) {
        add(&list, some);
    }
    let path = format!("{list}/accounts?limit=40");
    let walk = |start: &str, rel: &str| {
        let mut pages: Vec<Vec<String>> = vec![];
        let mut path = start.to_owned();
        loop {
            let (headers, page) = feed(&path, 1, 200);
            if page.as_array().unwrap().is_empty() {
                return pages;
            }
            pages.push(names(&page).into_iter().map(str::to_owned).collect());
            path = link(&headers, rel);
        }
    };
    let mut newest = people.clone();
    newest.sort();
    newest.reverse();
    let all = |pages: &[Vec<String>]| pages.concat();
    let pages = walk(&path, "next");
    assert_eq!(pages.iter().map(Vec::len).collect::<Vec<_>>(), [40, 40, 20]);
    let name = |id: &i64| format!("p{}", people.iter().position(|p| p == id).unwrap() + 1);
    assert_eq!(all(&pages), newest.iter().map(name).collect::<Vec<_>>());

    // Unfollowing somebody in the middle leaves no hole and repeats nobody.
    let gone = newest[45];
    send(&format!("/api/v1/accounts/{gone}/unfollow"), 1, "", "stop");
    let rest: Vec<_> = newest.iter().filter(|id| **id != gone).map(name).collect();
    assert_eq!(all(&walk(&path, "next")), rest);
    let oldest = newest.last().unwrap();
    let mut back = walk(&format!("{path}&min_id={oldest}"), "prev");
    back.reverse();
    assert_eq!(all(&back), rest[..98]);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn stream_of_a_deleted_list() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, _db, [_, bob, _], _) = world().await;
    let list = create("Live", "&exclusive=true");
    let id = list.rsplit('/').next().unwrap();
    add(&list, &[bob]);
    let open = || async {
        let url = format!(
            "ws://{HTTP}/api/v1/streaming?stream=user&access_token={:064x}",
            1
        );
        connect_async(url).await.unwrap().0
    };
    let subscribe = json!({"type":"subscribe","stream":"list","list":id}).to_string();
    let mut socket = open().await;
    socket
        .send(Message::Text(subscribe.clone().into()))
        .await
        .unwrap();
    /// The next event, or nothing once Fedis has closed the connection
    async fn next(
        socket: &mut (
                 impl StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin
             ),
    ) -> Option<Value> {
        loop {
            match tokio::time::timeout(LIMIT, socket.next()).await.unwrap() {
                Some(Ok(Message::Text(text))) => return serde_json::from_str(&text).ok(),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => (),
                _ => return None,
            }
        }
    }
    // The subscription takes effect a moment after the command.
    let mut heard = None;
    for n in 0..20 {
        publish(2, &format!("post{n}"), "");
        let wait = tokio::time::timeout(Duration::from_millis(500), next(&mut socket));
        if let Ok(event) = wait.await {
            heard = event;
            break;
        }
    }
    let heard = heard.unwrap();
    // Home stays silent, because the list is exclusive.
    assert_eq!(heard["stream"], json!(["list", id]));
    assert_eq!(heard["event"], "update");
    assert_eq!(call("DELETE", &list, 1, "").0, 200);
    // The next event of anybody ends the connection, so the client reads again.
    publish(3, "after", "");
    while let Some(event) = next(&mut socket).await {
        assert_eq!(event["stream"], json!(["list", id]));
    }
    // Nobody can subscribe to a list that does not exist.
    let mut socket = open().await;
    socket.send(Message::Text(subscribe.into())).await.unwrap();
    assert_eq!(next(&mut socket).await, None);
}
