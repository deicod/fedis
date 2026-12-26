//! Hashtags with their state and posts of other servers by their address here
use super::{
    mutes::{publish, remote, world},
    relationships::sql,
    status_http::send,
    *,
};
use serde_json::{Value, json};

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn hashtag_state() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, ..], _) = world().await;
    for (key, scope) in [(5, "write"), (6, "read:follows"), (7, "read:statuses")] {
        grant(&mut db, alice, key, scope).await;
    }
    // Nobody has used it yet.
    let path = "/api/v1/tags/CAFE%CC%81";
    let mut tag = json!({
        "id": "café", "name": "café", "url": "https://one.test/tags/caf%C3%A9", "history": []
    });
    let (headers, body) = feed(path, 0, 200);
    assert_eq!(body, tag);
    assert!(headers.to_lowercase().contains("cache-control: no-store"));
    let mut state = |following: bool| {
        tag["following"] = following.into();
        tag["featuring"] = false.into();
        tag.clone()
    };
    assert_eq!(feed(path, 1, 200).1, state(false));
    let change = |op: &str| send(&format!("{path}/{op}"), 1, "", op);
    assert_eq!(change("follow"), state(true));
    for (key, following) in [(1, true), (6, true), (2, false)] {
        assert_eq!(feed(path, key, 200).1, state(following), "{key}");
    }
    assert_eq!(feed("/api/v1/tags/cafe", 1, 200).1["following"], false);
    assert_eq!(change("unfollow"), state(false));
    assert_eq!(feed(path, 1, 200).1, state(false));

    for (key, code) in [(5, 403), (7, 403), (99, 401)] {
        feed(path, key, code);
    }
    for name in ["2026", "a-b", "%23news", "%20", &"a".repeat(101)] {
        feed(&format!("/api/v1/tags/{name}"), 0, 404);
    }
    for name in ["a%00", &"a".repeat(1025)] {
        feed(&format!("/api/v1/tags/{name}"), 0, 400);
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn copies_by_their_address() {
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut db, [_, bob, carol], [sam, _]) = world().await;
    let public = remote(&mut db, sam, "public", &[]).await;
    let private = remote(&mut db, sam, "private", &[]).await;
    let deleted = remote(&mut db, sam, "deleted", &[]).await;
    sql(
        &mut db,
        &format!("UPDATE fedis.posts SET audience='followers' WHERE id={private}"),
    )
    .await;
    sql(
        &mut db,
        &format!(
            "UPDATE fedis.posts SET deleted_at=now(),url=NULL,published_at=NULL,received_at=NULL,
            content_html=NULL,spoiler_text=NULL,sensitive=NULL,audience=NULL WHERE id={deleted}"
        ),
    )
    .await;
    // A profile and a post that only mention an address are not what it names. That
    // holds without federation and for addresses that nobody can resolve.
    sql(
        &mut db,
        "UPDATE fedis.accounts SET discoverable=true,bio='See https://peer.test/@pat and http://peer.test/@pat'
            WHERE username='bob'",
    )
    .await;
    publish(1, "Read https://peer.test/@pat", "");
    let mentions = |address: &str, more: &str| {
        let answer = feed(&format!("/api/v2/search?q={address}{more}"), 1, 200).1;
        ["accounts", "statuses", "hashtags"].map(|kind| answer[kind].as_array().unwrap().len())
    };
    let named = "https://peer.test/@pat";
    assert_eq!(mentions(named, ""), [1, 1, 0]);
    for address in [named, "http://peer.test/@pat"] {
        assert_eq!(mentions(address, "&resolve=true"), [0, 0, 0], "{address}");
    }
    drop(server);
    let start = || {
        wait_for_server(configured(
            &cluster.address(5432),
            "one.test",
            "serve",
            &[("FEDIS_ACTOR_KEY", &"ab".repeat(32))],
        ))
    };
    let server = start();
    let search = |address: &str, key| {
        let path = format!("/api/v2/search?q=https://one.test/{address}&resolve=true");
        feed(&path, key, 200).1
    };
    let found = |address: &str, key| -> Option<Value> {
        let answer = search(address, key);
        assert_eq!(answer["accounts"], json!([]), "{address}");
        let statuses = answer["statuses"].as_array().unwrap();
        assert!(statuses.len() < 2, "{address}");
        statuses.first().map(|post| post["id"].clone())
    };
    // Alice follows Sam, Bob doesn't.
    for address in ["@sam@peer.test", "@Sam@peer.test"] {
        for (post, key, visible) in [
            (&public, 1, true),
            (&public, 2, true),
            (&private, 1, true),
            (&private, 2, false),
            (&deleted, 1, false),
        ] {
            let expected = visible.then(|| json!(post));
            assert_eq!(
                found(&format!("{address}/{post}"), key),
                expected,
                "{post} {key}"
            );
        }
    }
    // Somebody else's name proves nothing.
    for address in [
        format!("@pat@peer.test/{public}"),
        format!("@sam@other.test/{public}"),
        format!("@sam/{public}"),
        "@sam@peer.test/1".into(),
    ] {
        assert_eq!(found(&address, 1), None, "{address}");
    }
    let path = format!("https://one.test/@sam@peer.test/{public}");
    let people = format!("/api/v1/accounts/search?q={path}&resolve=true");
    assert_eq!(feed(&people, 1, 200).1, json!([]));
    feed(&format!("/api/v2/search?q={path}&resolve=true"), 0, 401);
    // Without the wish to resolve it an address is only text.
    let plain = feed(&format!("/api/v2/search?q={path}"), 1, 200).1;
    assert_eq!(plain["statuses"], json!([]));

    let address = format!("@sam@peer.test/{public}");
    sql(
        &mut db,
        &format!(
            "INSERT INTO fedis.local_blocks(blocker,blocked) VALUES ({bob},{sam}),({sam},{carol})"
        ),
    )
    .await;
    for (key, expected) in [(1, Some(json!(public))), (2, None), (3, None)] {
        assert_eq!(found(&address, key), expected, "{key}");
    }
    // The rules about servers count as well.
    drop(server);
    sql(
        &mut db,
        "INSERT INTO fedis.domain_rules(domain,severity,created_by,reject_media,reject_reports,
            obfuscate,private_comment,public_comment)
         VALUES ('peer.test','suspend',1,false,false,false,'','')",
    )
    .await;
    let _server = start();
    assert_eq!(found(&address, 1), None);
}
