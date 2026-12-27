use super::*;

const PUBLIC: &str = "https://www.w3.org/ns/activitystreams#Public";

/// A peer reads a post at the address of its page and names it that way in
/// everything it sends. Its identity stays the only one we keep and send.
#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn web_addresses() -> Result<(), sqlx::Error> {
    let _guard = TEST_SIGNER.lock().await;
    let (_cluster, mut admin, pool) = local_database().await;
    owner(&mut admin).await?;
    sqlx::query("UPDATE fedis.accounts SET locked=false")
        .execute(&mut admin)
        .await?;
    let publish = async |audience: &str| {
        sqlx::query_scalar::<_, i64>(
            "SELECT fedis.publish(repeat('b',32)::bytea,NULL,'first','',false,NULL,$1,'{}',NULL,NULL,'public')",
        )
        .bind(audience)
        .fetch_one(&pool)
        .await
    };
    let alice = "https://local.test/users/alice";
    let Fixture { transport, log } = Fixture::start().await;
    let key = SigningKey::generate_rsa(RsaBits::Rsa2048).unwrap();
    for (path, media, doc) in [
        (
            "/users/bob",
            "application/activity+json",
            json!({"id":ACTOR,"type":"Person","preferredUsername":"bob","inbox":format!("{ACTOR}/inbox"),
                "publicKey":{"id":KID,"owner":ACTOR,"publicKeyPem":key.verifying_key().to_pem()}}),
        ),
        (
            "/.well-known/webfinger?resource=acct%3Abob%40peer.test",
            "application/jrd+json",
            json!({"subject":"acct:bob@peer.test",
                "links":[{"rel":"self","type":"application/activity+json","href":ACTOR}]}),
        ),
    ] {
        log.documents
            .lock()
            .unwrap()
            .insert(path.into(), (media, doc));
    }
    let app = crate::incoming::router(
        pool.clone(),
        "local.test".into(),
        [1; 32].into(),
        true,
        transport.clone(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (stop, shutdown) = tokio::sync::watch::channel(false);
    let worker = tokio::spawn(crate::jobs::run_federation_worker(
        pool.clone(),
        "local.test".into(),
        shutdown,
        transport.clone(),
        [1; 32].into(),
    ));
    let send = async |doc: serde_json::Value| {
        let body = doc.to_string();
        let now = SystemTime::now();
        let request = signed_body(&key, KID, "/inbox", false, now, body.as_bytes());
        assert_eq!(fetch(address, request).await.0, 202, "{doc}");
    };
    // Wait until everything has arrived and all answers and news have left.
    let settle = async |db: &mut sqlx::PgConnection| {
        timeout(Duration::from_secs(12), async {
            while sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM fedis.inbox) OR EXISTS(SELECT FROM fedis.jobs)
                 OR EXISTS(SELECT FROM fedis.deliveries WHERE outcome='pending')",
            )
            .fetch_one(&mut *db)
            .await
            .unwrap()
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("inbox and deliveries did not drain");
    };
    let received = |kind: &str| -> Vec<serde_json::Value> {
        let requests = log.requests.lock().unwrap();
        requests
            .iter()
            .filter(|r| r.method() == "POST")
            .map(|r| serde_json::from_slice::<serde_json::Value>(r.body()).unwrap())
            .filter(|doc| doc["type"] == kind)
            .collect()
    };
    send(serde_json::from_slice(BODY).unwrap()).await;
    settle(&mut admin).await;

    let post = publish("public").await?;
    let quiet = publish("followers").await?;
    let uri = format!("{alice}/statuses/{post}");
    let page = format!("https://local.test/@alice/{post}");

    // Read the same document at both addresses, each with its own signature.
    let read = async |path: &str, sign: bool| {
        let mut request = signed(&key, KID, path, false, SystemTime::now());
        if !sign {
            request.headers_mut().remove("signature");
        }
        let accept = "application/activity+json, text/html;q=0.1";
        request
            .headers_mut()
            .insert("accept", accept.parse().unwrap());
        fetch(address, request).await
    };
    for (there, here, url) in [
        (
            "/users/alice".into(),
            "/@alice".into(),
            "https://local.test/@alice",
        ),
        (
            format!("/users/alice/statuses/{post}"),
            format!("/@alice/{post}"),
            page.as_str(),
        ),
        // Bob follows Alice.
        (
            format!("/users/alice/statuses/{quiet}"),
            format!("/@alice/{quiet}"),
            &format!("https://local.test/@alice/{quiet}"),
        ),
    ] {
        let document = read(&there, true).await;
        assert_eq!(document.0, 200);
        let doc: serde_json::Value = serde_json::from_slice(&document.1).unwrap();
        assert_eq!(doc["id"], format!("https://local.test{there}"));
        assert_eq!(doc["url"], url);
        assert_eq!(read(&here, true).await, document);
        assert_eq!(read(&here, false).await.0, 401);
    }
    for path in ["/@alice/1", "/@nobody"] {
        assert_eq!(read(path, true).await, (404, Bytes::new()), "{path}");
    }

    let note = |name: &str| {
        json!({"type":"Note","id":format!("{ACTOR}/statuses/{name}"),"attributedTo":ACTOR,
            "to":[PUBLIC],"content":"text",
            "interactionPolicy":{"canQuote":{"automaticApproval":PUBLIC}}})
    };
    let mut reply = note("1");
    reply["inReplyTo"] = json!(page);
    let mut quote = note("2");
    quote["quote"] = json!(page);
    let like = json!({"id":"https://peer.test/like","type":"Like","actor":ACTOR,"object":page});
    for doc in [
        like.clone(),
        json!({"id":"https://peer.test/boost","type":"Announce","actor":ACTOR,"to":[PUBLIC],"object":page}),
        json!({"id":"https://peer.test/reply","type":"Create","actor":ACTOR,"to":[PUBLIC],"object":reply}),
        json!({"id":"https://peer.test/quote","type":"QuoteRequest","actor":ACTOR,"object":page,"instrument":quote}),
        json!({"id":"https://peer.test/flag","type":"Flag","actor":ACTOR,"object":[alice,page],"content":"look"}),
    ] {
        send(doc).await;
    }
    settle(&mut admin).await;
    let known = async |db: &mut sqlx::PgConnection| {
        sqlx::query_as::<_, (i64, i64, i64, i64, i64)>(
            "SELECT (SELECT count(*) FROM fedis.interactions WHERE post_id=$1 AND kind='favourite'),
                    (SELECT count(*) FROM fedis.posts WHERE boost_of_id=$1),
                    (SELECT count(*) FROM fedis.posts WHERE reply_to_uri=$2),
                    (SELECT count(*) FROM fedis.post_quotes WHERE target_id=$1 AND target_uri=$2),
                    (SELECT count(*) FROM fedis.report_posts WHERE post_id=$1)",
        )
        .bind(post)
        .bind(&uri)
        .fetch_one(db)
        .await
        .unwrap()
    };
    assert_eq!(known(&mut admin).await, (1, 1, 1, 1, 1));
    // Staff see the server that has reported and not who has signed.
    let case: String = sqlx::query_scalar(
        "SELECT entity::text FROM fedis.report_entities(ARRAY(SELECT id FROM fedis.reports),0)",
    )
    .fetch_one(&mut admin)
    .await?;
    assert!(!case.contains(ACTOR), "{case}");
    let case: serde_json::Value = serde_json::from_str(&case).unwrap();
    assert_eq!(case["account"]["username"], "peer.test");
    assert_eq!(case["comment"], "look");
    assert_eq!(case["statuses"][0]["id"], post.to_string());
    // An Undo can repeat the Like instead of naming it.
    send(json!({"id":"https://peer.test/undo","type":"Undo","actor":ACTOR,"object":like})).await;
    settle(&mut admin).await;
    assert_eq!(known(&mut admin).await, (0, 1, 1, 1, 1));

    // Bob approves a quote of his reply and withdraws that again.
    let quoted = format!("{ACTOR}/statuses/1");
    let quoting: i64 = sqlx::query_scalar(
        "SELECT fedis.publish(repeat('b',32)::bytea,NULL,'quote','',false,'en','public','{}',NULL,id)
         FROM fedis.posts WHERE object_uri=$1",
    )
    .bind(&quoted)
    .fetch_one(&mut admin)
    .await?;
    let quote = format!("https://local.test/@alice/{quoting}");
    let proof = format!("https://peer.test/proof/{quoting}");
    for (state, doc) in [
        (
            "accepted",
            json!({"id":format!("{proof}#accept"),"type":"Accept","actor":ACTOR,"result":proof,
                "object":{"id":format!("{alice}/statuses/{quoting}/quote-request"),"type":"QuoteRequest",
                    "actor":alice,"instrument":quote,"object":quoted}}),
        ),
        (
            "revoked",
            json!({"id":format!("{proof}#delete"),"type":"Delete","actor":ACTOR,
                "object":{"id":proof,"type":"QuoteAuthorization","attributedTo":ACTOR,
                    "interactingObject":quote,"interactionTarget":quoted}}),
        ),
    ] {
        settle(&mut admin).await;
        send(doc).await;
        settle(&mut admin).await;
        let now: String =
            sqlx::query_scalar("SELECT state FROM fedis.post_quotes WHERE post_id=$1")
                .bind(quoting)
                .fetch_one(&mut admin)
                .await?;
        assert_eq!(now, state);
    }

    // Search finds our own posts by either address without asking anybody.
    let signer = Signer::fixture();
    let executor = crate::search::Executor::new(pool.clone());
    let resolver = crate::search::Resolver {
        transport: &transport,
        signer: &signer,
        executor: &executor,
    };
    let asked = log.requests.lock().unwrap().len();
    let find = async |address: &str| {
        let hit = resolver.search(&[b'b'; 32], address, true).await.unwrap();
        hit.map(|hit| {
            assert_eq!(
                hit["status"]["url"],
                hit["status"]["uri"]
                    .as_str()
                    .unwrap()
                    .replace("/users/", "/@")
                    .replace("/statuses/", "/")
            );
            hit["status"]["id"].as_str().unwrap().to_owned()
        })
    };
    for id in [post, quiet] {
        assert_eq!(
            find(&format!("https://local.test/@alice/{id}")).await,
            Some(id.to_string())
        );
        assert_eq!(
            find(&format!("{alice}/statuses/{id}")).await,
            Some(id.to_string())
        );
    }
    assert_eq!(find("https://local.test/@alice/1").await, None);
    assert_eq!(find(&format!("https://local.test/@bob/{post}")).await, None);
    assert_eq!(log.requests.lock().unwrap().len(), asked);

    // Later news about the post use the identity from the first one.
    sqlx::query("SELECT fedis.edit_status($1,repeat('b',32)::bytea,'second')")
        .bind(post)
        .execute(&pool)
        .await?;
    settle(&mut admin).await;
    sqlx::query("SELECT fedis.delete_status($1,repeat('b',32)::bytea)")
        .bind(post)
        .execute(&pool)
        .await?;
    settle(&mut admin).await;
    for kind in ["Create", "Update"] {
        let news = received(kind);
        let news = news.iter().find(|doc| doc["object"]["id"] == uri).unwrap();
        assert_eq!(news["object"]["url"], page, "{kind}");
    }
    assert!(
        received("Delete")
            .iter()
            .any(|doc| doc["object"] == uri || doc["object"]["id"] == uri)
    );
    assert_eq!(find(&page).await, None);
    assert_eq!(read(&format!("/@alice/{post}"), true).await.0, 404);
    // A page follows a new handle, while the identity keeps the old one.
    sqlx::query("UPDATE fedis.accounts SET username='jo' WHERE username='alice'")
        .execute(&mut admin)
        .await?;
    let document = read("/users/alice", true).await;
    let doc: serde_json::Value = serde_json::from_slice(&document.1).unwrap();
    assert_eq!(doc["url"], "https://local.test/@jo");
    assert_eq!(read("/@jo", true).await, document);
    assert_eq!(read("/@alice", true).await.0, 404);
    assert_eq!(read(&format!("/@alice/{quiet}"), true).await.0, 200);
    stop.send(true).unwrap();
    worker.await.unwrap().unwrap();
    server.abort();
    Ok(())
}
