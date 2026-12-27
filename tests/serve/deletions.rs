use super::{
    event_stream::{line, open},
    status_http::*,
    *,
};
use futures_util::StreamExt;
use serde_json::Value;
use std::io::BufReader;
use tokio_tungstenite::{connect_async, tungstenite::Message};

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// The IDs of all deletions on a WebSocket up to this one
async fn on_socket(socket: &mut Socket, last: &str) -> Vec<String> {
    let mut seen = vec![];
    while seen.last().is_none_or(|id| id != last) {
        let message = tokio::time::timeout(LIMIT, socket.next()).await.unwrap();
        let Message::Text(text) = message.unwrap().unwrap() else {
            continue;
        };
        let frame: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(frame["stream"], serde_json::json!(["user"]));
        if frame["event"] == "delete" {
            seen.push(frame["payload"].as_str().unwrap().to_owned());
        }
    }
    seen
}

/// The same for server-sent events
fn on_events(stream: &mut BufReader<TcpStream>, last: &str) -> Vec<String> {
    let mut seen = vec![];
    while seen.last().is_none_or(|id| id != last) {
        if line(stream) == "event: delete" {
            seen.push(line(stream).strip_prefix("data: ").unwrap().to_owned());
        }
    }
    seen
}

fn id(post: &Value) -> String {
    post["id"].as_str().unwrap().to_owned()
}

/// The first pages answer 206 while the worker still fills home.
fn whole_home(key: u8) -> Value {
    for _ in 0..500 {
        let page = request_with_body(
            "GET",
            "/api/v1/timelines/home?limit=40",
            "application/json",
            "",
            &format!("Authorization: Bearer {key:064x}\r\n"),
        );
        let (headers, body) = page.split_once("\r\n\r\n").unwrap();
        if headers.starts_with("HTTP/1.1 200 ") {
            return serde_json::from_str(body).unwrap();
        }
        assert!(headers.starts_with("HTTP/1.1 206 "), "{page}");
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("home stays incomplete");
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn deletions_of_posts_from_rest() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, carol]) = local_accounts().await;
    for (account, key) in [(alice, 1), (bob, 2), (carol, 3)] {
        grant(&mut admin, account, key, "write").await;
    }
    sqlx::query("UPDATE fedis.user_tokens SET scopes=ARRAY['read','write','follow']")
        .execute(&mut admin)
        .await
        .unwrap();
    send(&format!("/api/v1/accounts/{bob}/follow"), 1, "", "bob");
    send("/api/v1/tags/news/follow", 1, "", "tag");
    let list = id(&send("/api/v1/lists", 1, "title=Live", "list"));
    send(
        &format!("/api/v1/lists/{list}/accounts"),
        1,
        &format!("account_ids[]={bob}"),
        "add",
    );
    let publish = |key: u8, visibility: &str, text: &str| {
        let body = format!("status={text}&visibility={visibility}");
        id(&send("/api/v1/statuses", key, &body, text))
    };
    let act = |post: &str, action: &str, key| {
        id(&mutate(
            "POST",
            &format!("{post}/{action}"),
            key,
            "",
            &[200],
        ))
    };
    let delete = |post: &str, key| {
        mutate("DELETE", post, key, "", &[200]);
    };
    let public = publish(2, "public", "public");
    let private = publish(2, "private", "private");
    let direct = publish(2, &format!("direct&recipient_ids[]={alice}"), "direct");
    let hidden = publish(2, &format!("direct&recipient_ids[]={carol}"), "hidden");
    let undone = publish(3, "public", "undone");
    let undone_boost = act(&undone, "reblog", 2);
    let original = publish(3, "public", "original");
    let boost = act(&original, "reblog", 2);
    let own_boost = act(&original, "reblog", 3);
    let tagged = publish(3, "public", "%23news");
    let unlisted = publish(3, "unlisted", "%23news+unlisted");
    // This one mentions the reader, who does not follow its author.
    let mention = publish(3, "public", "mention");
    // Home leaves this reply to somebody else out, although the reader may read it.
    let reply = publish(2, &format!("public&in_reply_to_id={mention}"), "reply");
    let mut recipients = async |post: &str| {
        sqlx::query("INSERT INTO fedis.post_recipients VALUES($1::bigint,$2,true)")
            .bind(post)
            .bind(alice)
            .execute(&mut admin)
            .await
            .unwrap();
    };
    recipients(&mention).await;
    let first = publish(2, "public", "%23news+first");
    recipients(&first).await;
    let home: Vec<_> = whole_home(1).as_array().unwrap().iter().map(id).collect();
    for shown in [&public, &private, &direct, &undone_boost, &boost, &tagged] {
        assert!(home.contains(shown));
    }
    for other in [&hidden, &unlisted, &mention, &reply, &undone, &original] {
        assert!(!home.contains(other));
    }

    // None of these connections has carried any of the posts.
    let connect = async |key: u8| {
        let url = format!("ws://{HTTP}/api/v1/streaming?stream=user&access_token={key:064x}");
        connect_async(url).await.unwrap().0
    };
    let mut reader = connect(1).await;
    let mut listed = open(&format!("list?list={list}"), 1);
    let mut other = open("user", 3);
    delete(&reply, 2);
    delete(&public, 2);
    delete(&private, 2);
    delete(&direct, 2);
    delete(&hidden, 2);
    act(&undone, "unreblog", 2);
    delete(&original, 3);
    delete(&tagged, 3);
    delete(&unlisted, 3);
    delete(&mention, 3);
    assert_eq!(
        on_socket(&mut reader, &mention).await,
        [
            reply.clone(),
            public.clone(),
            private.clone(),
            direct,
            undone_boost.clone(),
            boost.clone(),
            tagged.clone(),
            mention.clone()
        ]
    );
    assert_eq!(
        on_events(&mut listed, &boost),
        [reply, public, private, undone_boost, boost]
    );
    assert_eq!(
        on_events(&mut other, &mention),
        [
            hidden,
            original,
            own_boost,
            tagged,
            unlisted,
            mention.clone()
        ]
    );

    // Whoever may not read a post hears nothing of its end. The reader's own
    // post shows that everything before it has been routed.
    let mut quiet = async |change: &str, undo: &str, requests: &[(&str, &String, u8)]| {
        let barrier = publish(1, "public", &format!("barrier+{}", requests[0].1));
        sqlx::raw_sql(sqlx::AssertSqlSafe(change.to_owned()))
            .execute(&mut admin)
            .await
            .unwrap();
        for &(method, path, key) in requests {
            mutate(method, path, key, "", &[200]);
        }
        delete(&barrier, 1);
        assert_eq!(
            on_socket(&mut reader, &barrier).await,
            [barrier],
            "{change}"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(undo.to_owned()))
            .execute(&mut admin)
            .await
            .unwrap();
    };
    let unblock = "DELETE FROM fedis.local_blocks";
    let block = |blocker, blocked| {
        format!("INSERT INTO fedis.local_blocks(blocker,blocked) VALUES ({blocker},{blocked})")
    };
    quiet(&block(bob, alice), unblock, &[("DELETE", &first, 2)]).await;
    let second = publish(2, "public", "second");
    quiet(&block(alice, bob), unblock, &[("DELETE", &second, 2)]).await;
    // The author of a boosted post has blocked the reader.
    let boosted = publish(3, "public", "boosted");
    act(&boosted, "reblog", 2);
    let shared = publish(3, "public", "shared");
    act(&shared, "reblog", 2);
    quiet(
        &block(carol, alice),
        unblock,
        &[
            ("DELETE", &boosted, 3),
            ("POST", &format!("{shared}/unreblog"), 2),
        ],
    )
    .await;
    let exclusive = publish(2, "public", "%23news+exclusive");
    quiet(
        "UPDATE fedis.lists SET exclusive=true",
        "UPDATE fedis.lists SET exclusive=false",
        &[("DELETE", &exclusive, 2)],
    )
    .await;
    let last = publish(2, "public", "last");
    delete(&last, 2);
    assert_eq!(on_events(&mut listed, &last), [exclusive, last]);

    // A member without the permissions for such posts. Changing them ends the
    // grants, so this takes a new one.
    let team = publish(2, "private", "team");
    let letter = publish(2, &format!("direct&recipient_ids[]={alice}"), "letter");
    let barrier = publish(1, "public", "barrier");
    sqlx::query(
        "INSERT INTO fedis.membership_permissions SELECT id,name,false
        FROM fedis.account_memberships, unnest(ARRAY['read_followers_only','read_direct']) name
        WHERE account_id=$1",
    )
    .bind(alice)
    .execute(&mut admin)
    .await
    .unwrap();
    grant(&mut admin, alice, 4, "read").await;
    grant(&mut admin, alice, 5, "write").await;
    let mut reader = connect(4).await;
    delete(&team, 2);
    delete(&letter, 2);
    delete(&barrier, 5);
    assert_eq!(on_socket(&mut reader, &barrier).await, [barrier]);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn blocks_during_a_stalled_deletion() {
    use fedis::live::{Change, Channel, Delivery, Router, Update};
    use sha2::{Digest, Sha256};
    use tokio::sync::mpsc;
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut admin, [alice, bob, carol]) = local_accounts().await;
    for (account, key) in [(alice, 1), (bob, 2), (carol, 3)] {
        grant(&mut admin, account, key, "write").await;
    }
    sqlx::query("UPDATE fedis.user_tokens SET scopes=ARRAY['read','write','follow']")
        .execute(&mut admin)
        .await
        .unwrap();
    for author in [bob, carol] {
        let path = format!("/api/v1/accounts/{author}/follow");
        send(&path, 1, "", &path);
    }
    let pool = sqlx::PgPool::connect_with(cluster.primary().username("fedis_runtime"))
        .await
        .unwrap();
    let router = Router::new(pool, "one.test".into());
    // The reader takes the post at once, but not the boost at this place.
    for stalled in [1, 2] {
        let original = id(&send(
            "/api/v1/statuses",
            3,
            "status=original&visibility=public",
            &format!("original {stalled}"),
        ));
        let boost = |key| {
            id(&mutate(
                "POST",
                &format!("{original}/reblog"),
                key,
                "",
                &[200],
            ))
        };
        let (own, other) = (boost(3), boost(2));
        mutate("DELETE", &original, 3, "", &[200]);
        let (connection, writer) = router
            .connect(Sha256::digest(format!("{:064x}", 1)).into())
            .await
            .unwrap();
        router.subscribe(connection, Channel::Home).await.unwrap();
        let (tx, mut rx) = mpsc::channel::<String>(8);
        let (go, mut wait) = mpsc::channel::<()>(1);
        let mut place = 0;
        let run = tokio::spawn(writer.run(async move |d: Delivery| {
            let now = place;
            place += 1;
            tx.send(d.payload).await.map_err(|_| ())?;
            if now == stalled {
                wait.recv().await.ok_or(())?;
            }
            Ok(())
        }));
        router
            .route(Update::Batch(vec![Change {
                target: original.parse().unwrap(),
                recipient_id: None,
                staff_member_id: None,
                version: 2,
                event: "delete".into(),
            }]))
            .await;
        let mut next = async || tokio::time::timeout(LIMIT, rx.recv()).await.unwrap();
        assert_eq!(next().await, Some(original));
        assert_eq!(next().await, Some(own));
        if stalled == 2 {
            assert_eq!(next().await, Some(other));
        }
        sqlx::query("INSERT INTO fedis.local_blocks(blocker,blocked) VALUES ($1,$2)")
            .bind(bob)
            .bind(alice)
            .execute(&mut admin)
            .await
            .unwrap();
        if stalled == 1 {
            // The next check drops the ID that is still to come.
            tokio::time::sleep(Duration::from_millis(1500)).await;
            go.send(()).await.unwrap();
            let silence = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await;
            assert!(silence.is_err(), "{silence:?}");
            assert!(!run.is_finished());
            run.abort();
        } else {
            // This ID is on its way, so only the end of the connection helps.
            let start = Instant::now();
            assert_eq!(next().await, None);
            run.await.unwrap();
            assert!(start.elapsed() < Duration::from_millis(2500));
        }
        sqlx::query("DELETE FROM fedis.local_blocks")
            .execute(&mut admin)
            .await
            .unwrap();
    }
}
