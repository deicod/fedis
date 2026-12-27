use super::*;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};

const ALICE: &str = "https://local.test/users/alice";
const PUBLIC: &str = "https://www.w3.org/ns/activitystreams#Public";
async fn follow(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::raw_sql("SELECT fedis.cache_actor('https://peer.test/users/bob','bob','peer.test','key','pem',
            'https://peer.test/users/bob/inbox','https://peer.test/inbox');
        INSERT INTO fedis.local_follows(follower,followed,active)
            SELECT r.account_id,a.id,true FROM fedis.remote_actors r CROSS JOIN fedis.accounts a WHERE a.username='alice';")
        .execute(db).await?;
    Ok(())
}
pub(super) async fn drain(pool: &PgPool, kind: &str) -> Result<usize, sqlx::Error> {
    for n in 0..20 {
        let Some(job) = crate::jobs::claim(pool, "local.test", kind, 1).await?.pop() else {
            return Ok(n);
        };
        assert!(
            job.finish(pool, "local.test", async |tx| crate::jobs::process_batch(
                kind, &job, tx
            )
            .await)
                .await?
        );
    }
    panic!("queue {kind} did not drain")
}
pub(super) async fn take(pool: &PgPool) -> Result<Option<(String, Value)>, sqlx::Error> {
    let Some((j, t, d)) =
        sqlx::query_as::<_, (i64, i64, i64)>("SELECT * FROM fedis.claim_deliveries(1)")
            .fetch_optional(pool)
            .await?
    else {
        return Ok(None);
    };
    let route = sqlx::query_as::<_, (String, String)>(
        "SELECT inbox,payload FROM fedis.delivery_target($1,$2,$3)",
    )
    .bind(j)
    .bind(t)
    .bind(d)
    .fetch_optional(pool)
    .await?;
    sqlx::query("SELECT fedis.finish_delivery($1,$2,$3,0)")
        .bind(j)
        .bind(t)
        .bind(if route.is_some() { "sent" } else { "permanent" })
        .execute(pool)
        .await?;
    Ok(route.map(|(i, p)| (i, serde_json::from_str(&p).unwrap())))
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn profile_distribution() -> Result<(), sqlx::Error> {
    let (_cluster, mut db, pool) = local_database().await;
    owner(&mut db).await?;
    follow(&mut db).await?;
    sqlx::query(
        "SELECT fedis.update_profile(repeat('b',32)::bytea,'Alice B','<bio>&',
        ARRAY['website'],ARRAY['example.org'],NULL,true,NULL,NULL,NULL,NULL)",
    )
    .execute(&pool)
    .await?;
    assert_eq!(drain(&pool, "actor_update").await?, 1);
    let (inbox, doc) = take(&pool).await?.unwrap();
    assert_eq!(inbox, format!("{ACTOR}/inbox"));
    assert_eq!(doc["type"], "Update");
    let actor = crate::actors::document(&mut db, ALICE, &[1; 32])
        .await
        .unwrap()
        .unwrap();
    for field in [
        "name",
        "summary",
        "attachment",
        "discoverable",
        "manuallyApprovesFollowers",
    ] {
        assert_eq!(doc["object"][field], actor[field]);
    }
    assert_eq!(actor["name"], "Alice B");
    assert_eq!(actor["summary"], "&lt;bio&gt;&amp;");
    assert_eq!(actor["attachment"][0]["value"], "example.org");
    assert!(actor.get("source").is_none());
    sqlx::query("SELECT fedis.update_profile(repeat('b',32)::bytea,NULL,NULL,NULL,NULL,NULL,NULL,NULL,'private',NULL,NULL)").execute(&pool).await?;
    assert_eq!(drain(&pool, "actor_update").await?, 0);
    let reservation: String =
        sqlx::query_scalar("SELECT fedis.reserve_profile_images(repeat('b',32)::bytea)")
            .fetch_one(&pool)
            .await?;
    let images = json!([{"slot":"avatar","object_key":format!("d{}","a".repeat(64)),"bytes":80,"width":4,"height":3,"type":"image/jpeg"},
        {"slot":"header","object_key":format!("d{}","b".repeat(64)),"bytes":80,"width":8,"height":4,"type":"image/png"}]);
    sqlx::query("SELECT fedis.update_profile_images(repeat('b',32)::bytea,NULL,NULL,NULL,NULL,NULL,NULL,$1,$2::text::jsonb)")
        .bind(reservation).bind(images.to_string()).execute(&pool).await?;
    assert_eq!(drain(&pool, "actor_update").await?, 1);
    let (_, update) = take(&pool).await?.unwrap();
    let actor = crate::actors::document(&mut db, ALICE, &[1; 32])
        .await
        .unwrap()
        .unwrap();
    for field in ["icon", "image"] {
        assert_eq!(actor[field], update["object"][field]);
        let mime = if field == "icon" {
            "image/jpeg"
        } else {
            "image/png"
        };
        assert_eq!(actor[field]["mediaType"], mime);
        assert!(
            actor[field]["url"]
                .as_str()
                .unwrap()
                .starts_with("https://local.test/media/")
        );
    }
    assert!(take(&pool).await?.is_none());
    Ok(())
}
#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn poll_completion() -> Result<(), sqlx::Error> {
    let (_cluster, mut db, pool) = local_database().await;
    owner(&mut db).await?;
    follow(&mut db).await?;
    for votes in [0_i64, 1] {
        let id:i64=sqlx::query_scalar(
            r#"SELECT fedis.publish(repeat('b',32)::bytea,NULL,'poll','',false,'en','public','{}',
            spec => '{"options":["yes","no"],"multiple":false,"hide_totals":true,"expires_in":600}')"#)
            .fetch_one(&pool).await?;
        drain(&pool, "expand").await?;
        let (_, create) = take(&pool).await?.unwrap();
        assert_eq!(create["type"], "Create");
        assert!(create["object"]["oneOf"][0]["replies"]["totalItems"].is_null());
        if votes > 0 {
            sqlx::query("SELECT fedis.vote(repeat('b',32)::bytea,id,ARRAY[0]) FROM fedis.polls WHERE post_id=$1")
                .bind(id).execute(&mut db).await?;
        }
        assert_eq!(drain(&pool, "poll_close").await?, 0);
        sqlx::query("UPDATE fedis.polls SET expires_at=now()-interval '1 second' WHERE post_id=$1")
            .bind(id)
            .execute(&mut db)
            .await?;
        assert_eq!(drain(&pool, "poll_close").await?, 1);
        drain(&pool, "expand").await?;
        let (_, end) = take(&pool).await?.unwrap();
        assert_eq!(end["type"], "Update");
        assert_ne!(end["id"], create["id"]);
        assert_eq!(end["object"]["id"], create["object"]["id"]);
        assert!(end["object"]["closed"].is_string());
        assert_eq!(end["object"]["closed"], end["object"]["endTime"]);
        assert_eq!(end["object"]["oneOf"][0]["replies"]["totalItems"], votes);
        assert!(take(&pool).await?.is_none());
    }
    Ok(())
}
#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn mention_distribution() -> Result<(), sqlx::Error> {
    let (_cluster, mut db, pool) = local_database().await;
    owner(&mut db).await?;
    for user in ["bob", "carol"] {
        sqlx::query("SELECT fedis.cache_actor($1,$2,'peer.test',$1||'#key','pem',$1||'/inbox','https://peer.test/inbox')")
            .bind(format!("https://peer.test/users/{user}")).bind(user).execute(&pool).await?;
    }
    let publish = async |scope: &str, body: &str| {
        sqlx::query_scalar::<_, i64>(
            "SELECT fedis.publish(repeat('b',32)::bytea,NULL,$1,'',false,'en',$2,'{}')",
        )
        .bind(body)
        .bind(scope)
        .fetch_one(&pool)
        .await
    };
    let person = |name: &str| {
        format!(
            r#"<span class="h-card" translate="no"><a href="https://peer.test/users/{name}" class="u-url mention">@<span>{name}</span></a></span>"#
        )
    };
    publish("followers", "@bob@peer.test private").await?;
    publish("public", "user@bob@peer.test https://x.test/@bob@peer.test").await?;
    assert_eq!(drain(&pool, "expand").await?, 0);
    let id = publish(
        "unlisted",
        "Hello (@Bob@peer.test), @carol@peer.test! @bob@peer.test.",
    )
    .await?;
    assert_eq!(drain(&pool, "expand").await?, 1);
    let mut recipients = Vec::new();
    for _ in 0..2 {
        let (inbox, create) = take(&pool).await?.unwrap();
        recipients.push(inbox);
        assert_eq!(create["cc"], create["object"]["cc"]);
        assert_eq!(create["cc"][0], PUBLIC);
        assert_eq!(create["object"]["tag"].as_array().unwrap().len(), 2);
        assert_eq!(
            create["object"]["content"],
            format!(
                "<p>Hello ({0}), {1}! {0}.</p>",
                person("bob"),
                person("carol")
            )
        );
    }
    recipients.sort();
    assert_eq!(
        recipients,
        [
            format!("{ACTOR}/inbox"),
            "https://peer.test/users/carol/inbox".into()
        ]
    );
    let read = async || {
        let body: String = sqlx::query_scalar("SELECT payload FROM fedis.status_lookup($1,NULL)")
            .bind(id)
            .fetch_one(&pool)
            .await?;
        Ok::<Value, sqlx::Error>(serde_json::from_str(&body).unwrap())
    };
    assert_eq!(read().await?["mentions"].as_array().unwrap().len(), 2);
    sqlx::query("SELECT fedis.edit_status($1,repeat('b',32)::bytea,'only @carol@peer.test')")
        .bind(id)
        .execute(&pool)
        .await?;
    assert_eq!(read().await?["mentions"].as_array().unwrap().len(), 1);
    assert_eq!(read().await?["mentions"][0]["acct"], "carol@peer.test");
    drain(&pool, "expand").await?;
    for _ in 0..2 {
        let (_, edit) = take(&pool).await?.expect("previous recipient lost");
        assert_eq!(edit["type"], "Update");
        assert_eq!(edit["object"]["tag"].as_array().unwrap().len(), 1);
        assert_eq!(edit["object"]["tag"][0]["name"], "@carol@peer.test");
        assert_eq!(
            edit["object"]["content"],
            format!("<p>only {}</p>", person("carol"))
        );
        assert_eq!(edit["object"]["content"], read().await?["content"]);
    }
    let plain = publish("public", "no recipients").await?;
    sqlx::query("SELECT fedis.edit_status($1,repeat('b',32)::bytea,'hi @bob@peer.test')")
        .bind(plain)
        .execute(&pool)
        .await?;
    drain(&pool, "expand").await?;
    let (to, edit) = take(&pool).await?.expect("mention added in edit");
    assert_eq!(to, format!("{ACTOR}/inbox"));
    assert_eq!(edit["object"]["tag"][0]["href"], ACTOR);
    assert!(take(&pool).await?.is_none());
    Ok(())
}
#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn unknown_mentions() -> Result<(), sqlx::Error> {
    let _guard = TEST_SIGNER.lock().await;
    let (_cluster, mut db, pool) = local_database().await;
    owner(&mut db).await?;
    let Fixture { transport, log } = Fixture::start().await;
    let key = SigningKey::generate_rsa(RsaBits::Rsa2048).unwrap();
    {
        let mut docs = log.documents.lock().unwrap();
        docs.insert(
            "/users/bob".into(),
            (
                "application/activity+json",
                json!({
        "id":ACTOR,"type":"Person","preferredUsername":"bob","inbox":format!("{ACTOR}/inbox"),
        "publicKey":{"id":KID,"owner":ACTOR,"publicKeyPem":key.verifying_key().to_pem()}}),
            ),
        );
        docs.insert("/.well-known/webfinger?resource=acct%3Abob%40peer.test".into(),
            ("application/jrd+json",json!({"subject":"acct:bob@peer.test","links":[{"rel":"self","type":"application/activity+json","href":ACTOR}]})));
    }
    sqlx::query("SELECT fedis.publish(repeat('b',32)::bytea,NULL,'Hello @bob@peer.test','',false,'en','public','{}')")
        .execute(&pool).await?;
    let (stop, shutdown) = tokio::sync::watch::channel(false);
    let worker = tokio::spawn(crate::jobs::run_federation_worker(
        pool.clone(),
        "local.test".into(),
        shutdown,
        transport,
        [1; 32].into(),
    ));
    let sent = timeout(Duration::from_secs(8), async {
        loop {
            if let Some(req) = log
                .requests
                .lock()
                .unwrap()
                .iter()
                .find(|r| r.method() == "POST")
            {
                assert!(req.headers().contains_key("signature"));
                assert_eq!(req.uri().path(), "/users/bob/inbox");
                break serde_json::from_slice::<Value>(req.body()).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    stop.send(true).unwrap();
    worker.await.unwrap().unwrap();
    let sent = sent.expect("no delivery after WebFinger");
    assert_eq!(sent["object"]["tag"][0]["href"], ACTOR);
    // The name became a link here and there, although the post came first.
    let html = format!(
        r#"<p>Hello <span class="h-card" translate="no"><a href="{ACTOR}" class="u-url mention">@<span>bob</span></a></span></p>"#
    );
    assert_eq!(sent["object"]["content"], html);
    let stored: (String, i64) = sqlx::query_as("SELECT content_html,version FROM fedis.posts")
        .fetch_one(&mut db)
        .await?;
    assert_eq!(stored, (html, 1));
    Ok(())
}
async fn receive(pool: &PgPool, doc: Value) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT fedis.accept_inbox($1,$2,'https://local.test/inbox',$3)")
        .bind(ACTOR)
        .bind(KID)
        .bind(doc.to_string().as_bytes())
        .execute(pool)
        .await?;
    sqlx::query(
        "SELECT * FROM fedis.claim_jobs('incoming_activity',1) j,
        LATERAL fedis.inbox_step(j.job_id,j.generation,NULL,NULL)",
    )
    .execute(pool)
    .await?;
    Ok(())
}
async fn receive_reference(pool: &PgPool, request: &Value) -> Result<(), sqlx::Error> {
    let quote = request["instrument"]["id"].as_str().unwrap();
    let mut conn = pool.acquire().await?;
    crate::abuse::Attempt::new("post")
        .check(&mut conn, None, Some(&ACTOR.parse().unwrap()))
        .await
        .unwrap();
    drop(conn);
    let mut reference = request.clone();
    reference["instrument"] = json!(quote);
    sqlx::query("SELECT fedis.accept_inbox($1,$2,'https://local.test/inbox',$3)")
        .bind(ACTOR)
        .bind(KID)
        .bind(reference.to_string().as_bytes())
        .execute(pool)
        .await?;
    let job = crate::jobs::claim(pool, "local.test", "incoming_activity", 1)
        .await?
        .pop()
        .unwrap();
    let (op, uri, signer): (String, String, String) =
        sqlx::query_as("SELECT operation,uri,signer FROM fedis.inbox_step($1,$2,NULL,NULL)")
            .bind(job.id)
            .bind(job.generation)
            .fetch_one(pool)
            .await?;
    assert_eq!(op, "fetch");
    assert_eq!(uri, quote);
    assert_eq!(signer, "https://local.test/actor");
    sqlx::query("SELECT * FROM fedis.inbox_step($1,$2,NULL,$3)")
        .bind(job.id)
        .bind(job.generation)
        .bind(request["instrument"].to_string())
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn incoming_quote_distribution() -> Result<(), sqlx::Error> {
    let (_cluster, mut db, pool) = local_database().await;
    owner(&mut db).await?;
    sqlx::query("SELECT fedis.cache_actor($1,'bob','peer.test',$2,'pem',$1 || '/inbox','https://peer.test/inbox')")
        .bind(ACTOR).bind(KID).execute(&pool).await?;
    for policy in ["public", "manual", "nobody"] {
        let id:i64=sqlx::query_scalar("SELECT fedis.publish(repeat('b',32)::bytea,NULL,'post','',false,'en','public','{}',NULL,NULL,$1)")
            .bind(policy).fetch_one(&pool).await?;
        let original = format!("{ALICE}/statuses/{id}");
        let quote = format!("{ACTOR}/statuses/{id}");
        let request = json!({"id":format!("{quote}/request"),"type":"QuoteRequest","actor":ACTOR,"object":original,
            "instrument":{"type":"Note","id":quote,"attributedTo":ACTOR,"to":[PUBLIC],
                "content":"commentary","quote":original}});
        let mut bad = request.clone();
        bad["instrument"]["attributedTo"] = json!("https://other.test/forged");
        receive(&pool, bad).await?;
        assert!(take(&pool).await?.is_none());
        if policy == "manual" {
            receive_reference(&pool, &request).await?;
        } else {
            receive(&pool, request.clone()).await?;
        }
        receive(&pool, request.clone()).await?;
        let decide = async |state: &str, post: i64| {
            sqlx::query_scalar::<_, bool>("SELECT fedis.decide_quote(repeat('b',32)::bytea,$1,$2)")
                .bind(post)
                .bind(state)
                .fetch_one(&pool)
                .await
        };
        if policy == "manual" {
            assert!(take(&pool).await?.is_none());
            let post: i64 =
                sqlx::query_scalar("SELECT post_id FROM fedis.post_quotes WHERE target_id=$1")
                    .bind(id)
                    .fetch_one(&mut db)
                    .await?;
            assert!(decide("accepted", post).await?);
        }
        let (inbox, response) = take(&pool).await?.expect("missing quote decision");
        assert_eq!(inbox, format!("{ACTOR}/inbox"));
        assert_eq!(response["object"]["id"], request["id"]);
        assert_eq!(response["object"]["instrument"], quote);
        assert!(take(&pool).await?.is_none());
        if policy == "nobody" {
            assert_eq!(response["type"], "Reject");
            assert!(response.get("result").is_none());
            continue;
        }
        assert_eq!(response["type"], "Accept");
        let post: i64 =
            sqlx::query_scalar("SELECT post_id FROM fedis.post_quotes WHERE target_id=$1")
                .bind(id)
                .fetch_one(&mut db)
                .await?;
        let proof = response["result"].as_str().unwrap();
        let read = async || {
            sqlx::query_scalar::<_, Option<String>>(
                "SELECT fedis.read_quote_authorization($1,NULL)",
            )
            .bind(proof)
            .fetch_one(&pool)
            .await
        };
        let stamp: Value = serde_json::from_str(&read().await?.unwrap()).unwrap();
        assert_eq!(stamp["interactingObject"], quote);
        assert_eq!(stamp["interactionTarget"], original);
        assert!(decide("revoked", post).await?);
        assert!(read().await?.is_none());
        drain(&pool, "quote_revoke").await?;
        let (inbox, revoked) = take(&pool).await?.unwrap();
        assert_eq!(inbox, format!("{ACTOR}/inbox"));
        assert_eq!(revoked["type"], "Delete");
        assert_eq!(revoked["object"]["id"], proof);
        assert_eq!(revoked["object"]["type"], "QuoteAuthorization");
        assert!(take(&pool).await?.is_none());
    }
    Ok(())
}
#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn quote_copy_updates() -> Result<(), sqlx::Error> {
    let (_cluster, mut db, pool) = local_database().await;
    owner(&mut db).await?;
    follow(&mut db).await?;
    // Alice quotes Carol, because her own posts need no approval.
    sqlx::raw_sql(
        "SELECT fedis.provision_owner('carol@local.test','carol',repeat('y',32)::bytea);
         UPDATE fedis.users SET state='active',handoff_digest=NULL,handoff_expires_at=NULL;
         INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,
             grant_generation,callback,scopes)
         SELECT repeat('d',32)::bytea,repeat('e',32)::bytea,m.id,a.id,a.grant_generation,
             a.callbacks[1],a.scopes FROM fedis.oauth_applications a
         CROSS JOIN fedis.account_memberships m JOIN fedis.accounts c ON c.id=m.account_id
         WHERE c.username='carol' AND a.id>0",
    )
    .execute(&mut db)
    .await?;
    let post: i64 = sqlx::query_scalar(
        "SELECT fedis.publish(repeat('d',32)::bytea,NULL,'base','',false,'en','public','{}')",
    )
    .fetch_one(&pool)
    .await?;
    let comment:i64=sqlx::query_scalar("SELECT fedis.publish(repeat('b',32)::bytea,NULL,'comment','',false,'en','public','{}',NULL,$1)")
        .bind(post).fetch_one(&pool).await?;
    drain(&pool, "expand").await?;
    let (_, create) = take(&pool).await?.unwrap();
    assert_eq!(create["type"], "Create");
    assert!(create["object"].get("quoteAuthorization").is_none());
    let mut stamp = Value::Null;
    for state in ["accepted", "revoked"] {
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT fedis.decide_quote(repeat('d',32)::bytea,$1,$2)")
                .bind(comment)
                .bind(state)
                .fetch_one(&pool)
                .await?
        );
        drain(&pool, "expand").await?;
        let (_, update) = take(&pool).await?.expect("missing quote Update");
        assert_eq!(update["type"], "Update");
        assert_eq!(
            update["object"]["id"],
            format!("{ALICE}/statuses/{comment}")
        );
        let read: String = sqlx::query_scalar("SELECT fedis.read_note($1,NULL)")
            .bind(format!("{ALICE}/statuses/{comment}"))
            .fetch_one(&pool)
            .await?;
        let note: Value = serde_json::from_str(&read).unwrap();
        assert_eq!(
            note["quoteAuthorization"],
            update["object"]["quoteAuthorization"]
        );
        if state == "accepted" {
            stamp = note["quoteAuthorization"].clone();
            assert!(stamp.is_string());
            assert_eq!(
                note["quote"],
                format!("https://local.test/users/carol/statuses/{post}")
            );
        } else {
            assert!(note.get("quoteAuthorization").is_none());
            drain(&pool, "quote_revoke").await?;
            let (_, revoke) = take(&pool).await?.unwrap();
            assert_eq!(revoke["type"], "Delete");
            assert_eq!(revoke["object"]["id"], stamp);
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn fetched_quote_distribution() -> Result<(), sqlx::Error> {
    let (_cluster, mut db, pool) = local_database().await;
    owner(&mut db).await?;
    sqlx::query("SELECT fedis.cache_actor($1,'bob','peer.test',$2,'pem',$1 || '/inbox','https://peer.test/inbox')")
        .bind(ACTOR).bind(KID).execute(&pool).await?;
    let id:i64=sqlx::query_scalar("SELECT fedis.publish(repeat('b',32)::bytea,NULL,'post','',false,'en','public','{}',NULL,NULL,'public')")
        .fetch_one(&pool).await?;
    let target = format!("{ALICE}/statuses/{id}");
    let sender = ACTOR.parse().unwrap();
    // Exhaust the fingerprint via the normal HTTP admission path.
    for _ in 0..8 {
        crate::abuse::Attempt::post("same body", 0)
            .check(&mut db, None, Some(&sender))
            .await
            .unwrap();
    }
    for (n, content) in [
        "\u{a0}same body\n".to_string(),
        "@".repeat(129),
        "allowed".into(),
    ]
    .iter()
    .enumerate()
    {
        let quote = format!("{ACTOR}/statuses/{n}");
        let request = json!({"id":format!("{quote}/request"),"type":"QuoteRequest","actor":ACTOR,"object":target,
          "instrument":{"type":"Note","id":quote,"attributedTo":ACTOR,"to":[PUBLIC],
           "cc":[ALICE, format!("{ACTOR}/followers")],"tag":[{"type":"Mention"},{"type":"Mention"}],
           "content":content,"quote":target}});
        receive_reference(&pool, &request).await?;
        assert_eq!(
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM fedis.posts WHERE object_uri=$1)"
            )
            .bind(quote)
            .fetch_one(&mut db)
            .await?,
            n == 2
        );
        assert_eq!(take(&pool).await?.is_some(), n == 2);
    }
    for (reason, hits) in [
        ("actor_post", 11),
        ("origin_post", 11),
        ("actor_mentions", 4),
        ("origin_mentions", 133),
        ("mention_burst", 2),
    ] {
        assert_eq!(
            sqlx::query_scalar::<_, i32>("SELECT hits FROM fedis.abuse_counts WHERE reason=$1")
                .bind(reason)
                .fetch_one(&mut db)
                .await?,
            hits,
            "{reason}"
        );
    }
    Ok(())
}

/// Staff authority for the only local profile over these authors
async fn appoint(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(
        "UPDATE fedis.oauth_applications SET scopes=scopes||ARRAY['admin:write'];
        SELECT fedis.set_staff(user_id,id,ARRAY['instance_admin'],ARRAY['instance']) FROM fedis.account_memberships;
        INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
            SELECT repeat('s',32)::bytea,repeat('s',32)::bytea,m.id,a.id,a.grant_generation,'https://a.test/end',ARRAY['admin:write']
            FROM fedis.account_memberships m JOIN fedis.oauth_applications a ON a.id>0 LIMIT 1;",
    )
    .execute(db)
    .await?;
    Ok(())
}
/// Everything that leaves, also behind deliveries that are refused
async fn outgoing(
    db: &mut PgConnection,
    pool: &PgPool,
) -> Result<Vec<(String, Value)>, sqlx::Error> {
    let mut sent = vec![];
    drain(pool, "expand").await?;
    for _ in 0..20 {
        sent.extend(take(pool).await?);
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM fedis.deliveries WHERE outcome='pending')",
        )
        .fetch_one(&mut *db)
        .await?;
        if !waiting {
            return Ok(sent);
        }
    }
    panic!("deliveries keep waiting")
}
async fn decide(pool: &PgPool, post: i64, action: &str, lifted: Option<i64>) -> Option<i64> {
    sqlx::query_scalar("SELECT fedis.post_action(repeat('s',32)::bytea,$1,$2,NULL,'',$3)")
        .bind(post)
        .bind(action)
        .bind(lifted)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A Delete goes out once. Nothing announces the post again after a restore.
#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn removed_post_distribution() -> Result<(), sqlx::Error> {
    let (_cluster, mut db, pool) = local_database().await;
    owner(&mut db).await?;
    follow(&mut db).await?;
    appoint(&mut db).await?;
    for (visibility, early) in [("public", false), ("public", true), ("followers", false)] {
        let post: i64 = sqlx::query_scalar(
            r#"SELECT fedis.publish(repeat('b',32)::bytea,NULL,'poll','',false,'en',$1,'{}',
            spec => '{"options":["yes","no"],"multiple":false,"hide_totals":false,"expires_in":600}')"#,
        )
        .bind(visibility)
        .fetch_one(&pool)
        .await?;
        drain(&pool, "expand").await?;
        let (_, create) = take(&pool).await?.unwrap();
        assert_eq!(create["type"], "Create");

        // Somebody elsewhere has liked it, but doesn't follow the author.
        sqlx::query(
            "INSERT INTO fedis.interactions(account_id,post_id,kind)
             SELECT fedis.cache_actor('https://fan.test/users/fan','fan','fan.test','fan','pem','https://fan.test/inbox',NULL),$1,'favourite'",
        )
        .bind(post)
        .execute(&mut db)
        .await?;

        // A boost that still waits for its delivery never arrives.
        let boost = async |adding: bool| {
            sqlx::query("SELECT fedis.change_boost(repeat('b',32)::bytea,$1,$2)")
                .bind(post)
                .bind(adding)
                .execute(&pool)
                .await
        };
        if visibility == "public" {
            boost(true).await?;
            drain(&pool, "expand").await?;
        }

        // The Delete still arrives if staff changes its mind before.
        let removal = decide(&pool, post, "delete", None).await.unwrap();
        if early {
            assert_eq!(
                decide(&pool, post, "reverse", Some(removal)).await,
                Some(removal)
            );
        }
        let mut inboxes = vec![];
        for (inbox, delete) in outgoing(&mut db, &pool).await? {
            assert_eq!(delete["type"], "Delete");
            assert_eq!(delete["object"]["id"], create["object"]["id"]);
            inboxes.push(inbox);
        }
        inboxes.sort();
        let fan = ["https://fan.test/inbox", "https://peer.test/inbox"];
        assert_eq!(inboxes, fan[usize::from(visibility != "public")..]);
        if !early {
            assert_eq!(
                decide(&pool, post, "reverse", Some(removal)).await,
                Some(removal)
            );
        }

        // Neither the restore nor a boost, a vote, an edit or the end of the poll.
        if visibility == "public" {
            boost(false).await?;
            outgoing(&mut db, &pool).await?;
            boost(true).await?;
            assert!(outgoing(&mut db, &pool).await?.is_empty());
            boost(false).await?;
            assert!(outgoing(&mut db, &pool).await?.is_empty());
        }
        sqlx::query("SELECT fedis.vote(repeat('b',32)::bytea,id,ARRAY[0]) FROM fedis.polls WHERE post_id=$1")
            .bind(post)
            .execute(&mut db)
            .await?;
        assert!(outgoing(&mut db, &pool).await?.is_empty());
        sqlx::query("SELECT fedis.edit_status($1,repeat('b',32)::bytea,'edited')")
            .bind(post)
            .execute(&pool)
            .await?;
        sqlx::query("UPDATE fedis.polls SET expires_at=now()-interval '1 second' WHERE post_id=$1")
            .bind(post)
            .execute(&mut db)
            .await?;
        assert_eq!(drain(&pool, "poll_close").await?, 1);
        assert!(outgoing(&mut db, &pool).await?.is_empty(), "{visibility}");
        // The writer of home still knows who followed at the publication.
        let bound: bool = sqlx::query_scalar(
            "SELECT count(*)=3 AND bool_and(c.last_follower IS NOT NULL) AND count(payload)=0
             FROM fedis.outbound_creates c JOIN fedis.post_events e ON e.id=c.event WHERE e.post_id=$1",
        )
        .bind(post)
        .fetch_one(&mut db)
        .await?;
        assert!(bound);
        // A cover has no version of its own and travels with nothing.
        decide(&pool, post, "mark_as_sensitive", None)
            .await
            .unwrap();
        assert!(outgoing(&mut db, &pool).await?.is_empty());
    }
    Ok(())
}

const LIVE: &str = "SELECT count(*) FROM fedis.posts WHERE deleted_at IS NULL";
/// Do what the queue does with an activity and count the posts afterwards.
async fn process(
    db: &mut PgConnection,
    pool: &PgPool,
    doc: &Value,
    call: &'static str,
) -> Result<i64, sqlx::Error> {
    let work: i64 = sqlx::query_scalar(
        "INSERT INTO fedis.inbox(sender,key_id,target,body)
         VALUES($1,'key','https://local.test/inbox',$2) RETURNING id",
    )
    .bind(ACTOR)
    .bind(doc.to_string().into_bytes())
    .fetch_one(&mut *db)
    .await?;
    sqlx::query(call).bind(work).execute(pool).await?;
    sqlx::query_scalar(LIVE).fetch_one(db).await
}

/// A waiting quote request carries the text, so it ends with the removal.
#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn removed_quote_request() -> Result<(), sqlx::Error> {
    let (_cluster, mut db, pool) = local_database().await;
    owner(&mut db).await?;
    follow(&mut db).await?;
    appoint(&mut db).await?;
    let note = json!({"type":"Create","actor":ACTOR,"id":"https://peer.test/create",
        "object":{"type":"Note","attributedTo":ACTOR,"id":"https://peer.test/n","content":"first",
        "published":"2026-01-01T00:00:00Z","to":[PUBLIC],
        "interactionPolicy":{"canQuote":{"manualApproval":[PUBLIC]}}}});
    process(&mut db, &pool, &note, "SELECT fedis.import_note($1)").await?;
    let target: i64 = sqlx::query_scalar("SELECT id FROM fedis.posts")
        .fetch_one(&mut db)
        .await?;
    for removed in [false, true] {
        let quote: i64 = sqlx::query_scalar(
            "SELECT fedis.publish(repeat('b',32)::bytea,NULL,$2,'',false,'en','public','{}',quoted=>$1)",
        )
        .bind(target)
        .bind(format!("quote {removed}"))
        .fetch_one(&pool)
        .await?;
        if removed {
            let removal = decide(&pool, quote, "delete", None).await.unwrap();
            assert_eq!(
                decide(&pool, quote, "reverse", Some(removal)).await,
                Some(removal)
            );
        }
        let kinds: Vec<_> = outgoing(&mut db, &pool)
            .await?
            .iter()
            .map(|(_, doc)| doc["type"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            kinds.contains(&"QuoteRequest".to_owned()),
            !removed,
            "{kinds:?}"
        );
        assert_eq!(kinds.contains(&"Delete".to_owned()), removed, "{kinds:?}");
        assert!(!removed || kinds.iter().all(|k| k == "Delete"), "{kinds:?}");
    }
    Ok(())
}

/// A removed post from elsewhere stays away and nobody hears of it.
#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn removed_remote_post() -> Result<(), sqlx::Error> {
    let (_cluster, mut db, pool) = local_database().await;
    owner(&mut db).await?;
    follow(&mut db).await?;
    appoint(&mut db).await?;
    sqlx::query("INSERT INTO fedis.local_follows(follower,followed,active) SELECT a.id,r.account_id,true FROM fedis.remote_actors r CROSS JOIN fedis.accounts a WHERE a.username='alice'")
        .execute(&mut db)
        .await?;
    let uri = format!("{ACTOR}/statuses/1");
    let activity = |kind: &str, id: &str, updated: Value| {
        json!({"@context":"https://www.w3.org/ns/activitystreams","type":kind,"id":format!("{uri}/{id}"),
            "actor":ACTOR,"to":PUBLIC,"cc":format!("{ACTOR}/followers"),"object":{"type":"Note","id":uri,
            "attributedTo":ACTOR,"content":"<p>unwanted</p>","to":PUBLIC,"cc":format!("{ACTOR}/followers"),
            "published":"2026-01-01T00:00:00Z","updated":updated}})
    };
    let import = "SELECT fedis.import_note($1)";
    let create = activity("Create", "activity", Value::Null);
    assert_eq!(process(&mut db, &pool, &create, import).await?, 1);
    let post: i64 = sqlx::query_scalar("SELECT id FROM fedis.posts")
        .fetch_one(&mut db)
        .await?;
    let removal = decide(&pool, post, "delete", None).await.unwrap();
    assert_eq!(decide(&pool, post, "delete", None).await, None);
    assert_eq!(decide(&pool, post, "reverse", Some(removal)).await, None);

    // The same Note again, a new activity for it, an edit and the deletion by
    // its author change nothing.
    assert_eq!(process(&mut db, &pool, &create, import).await?, 0);
    let again = activity("Create", "again", Value::Null);
    assert_eq!(process(&mut db, &pool, &again, import).await?, 0);
    let edit = activity("Update", "edit", json!("2026-01-02T00:00:00Z"));
    assert_eq!(
        process(
            &mut db,
            &pool,
            &edit,
            "SELECT * FROM fedis.update_note($1,NULL,NULL)"
        )
        .await?,
        0
    );
    let end = json!({"type":"Delete","id":format!("{uri}/delete"),"actor":ACTOR,"object":uri});
    assert_eq!(
        process(&mut db, &pool, &end, "SELECT fedis.delete_note($1)").await?,
        0
    );
    receive(
        &pool,
        json!({"@context":"https://www.w3.org/ns/activitystreams","type":"Announce",
        "id":format!("{ACTOR}/statuses/2/activity"),"actor":ACTOR,"object":uri,
        "published":"2026-01-02T00:00:00Z","to":PUBLIC,"cc":format!("{ACTOR}/followers")}),
    )
    .await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(LIVE)
            .fetch_one(&mut db)
            .await?,
        0
    );
    assert!(outgoing(&mut db, &pool).await?.is_empty());
    let quiet: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM fedis.outbound_deletes) AND NOT EXISTS(SELECT FROM fedis.deliveries)
         AND NOT EXISTS(SELECT FROM fedis.removed_posts) AND NOT EXISTS(SELECT FROM fedis.appeals)",
    )
    .fetch_one(&mut db)
    .await?;
    assert!(quiet);
    Ok(())
}
