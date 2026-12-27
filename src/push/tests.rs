use super::*;
use crate::{passkey, recovery, support::Cluster, totp};
use sha2::{Digest, Sha256};

fn fixture() -> (Arc<Service>, Value) {
    let (key, auth) = ece::generate_keypair_and_auth_secret().unwrap();
    let public = URL_SAFE_NO_PAD.encode(key.pub_as_raw().unwrap());
    let device = json!({"standard":true,"endpoint":"https://push.test/device-secret",
        "keys":{"auth":URL_SAFE_NO_PAD.encode(auth),"p256dh":public}});
    (
        Arc::new(Service {
            transport: Transport::with_resolver(Arc::new(|host| {
                let ip = if host == "push.test" {
                    "93.184.216.34"
                } else {
                    "127.0.0.1"
                };
                Ok(vec![ip.parse().unwrap()])
            })),
            keys: Some((XChaCha20Poly1305::new(&[1; 32].into()), public)),
        }),
        device,
    )
}

#[tokio::test]
async fn validation_and_storage() {
    let (service, device) = fixture();
    let mut legacy = device.clone();
    legacy.as_object_mut().unwrap().remove("standard");
    assert_eq!(service.seal(&[1; 32], legacy).await, Err(BAD));
    let mut invalid = [0; 65];
    invalid[0] = 4;
    assert!(!valid_key(&URL_SAFE_NO_PAD.encode(invalid), &[1; 16]));
    for patch in [
        json!({"standard":false}),
        json!({"keys":{"auth":"bad","p256dh":"bad"}}),
        json!({"endpoint":"http://push.test/"}),
        json!({"endpoint":"https:push.test/"}),
        json!({"endpoint":"https://private.test/"}),
        json!({"endpoint":"https://user@push.test/"}),
        json!({"endpoint":"https://push.test/#secret"}),
    ] {
        let mut bad = device.clone();
        bad.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert_eq!(service.seal(&[1; 32], bad).await, Err(BAD));
    }
    let (sealed, _) = service.seal(&[1; 32], device.clone()).await.unwrap();
    assert!(!String::from_utf8_lossy(&sealed).contains("device-secret"));
    assert_eq!(service.response(&[2; 32], 1, &sealed, "{}"), Err(BUSY));
    let response = service.response(&[1; 32], 1, &sealed, "{}").unwrap();
    assert_eq!(response["endpoint"], device["endpoint"]);
    assert!(response.get("keys").is_none());
    assert_eq!(
        preferences(&json!({"data":{"policy":"bad"}}), "POST"),
        Err(BAD)
    );
    assert_eq!(
        preferences(&json!({"data":{"alerts":{"mention":"false"}}}), "POST"),
        Err(BAD)
    );
}

async fn database_fixture() -> Result<(Cluster, sqlx::PgConnection, Instance), sqlx::Error> {
    let cluster = Cluster::start(19);
    let mut db = database::connect(&cluster.primary()).await.unwrap();
    sqlx::raw_sql(
        "CREATE ROLE fedis_migrator LOGIN; CREATE ROLE fedis_runtime LOGIN;
        CREATE ROLE fedis_operator NOLOGIN; CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;",
    )
    .execute(&mut db)
    .await?;
    database::migrate(&cluster.primary().username("fedis_migrator"), "one.test")
        .await
        .unwrap();
    let pool = sqlx::PgPool::connect_with(cluster.primary().username("fedis_runtime")).await?;
    sqlx::raw_sql("INSERT INTO fedis.oauth_applications(client_id,secret_digest,name,callbacks,scopes)
        VALUES ('client',sha256('secret'),'app',ARRAY['https://app.test'],ARRAY['push','read']);
        SELECT fedis.provision_owner('alice@one.test','alice',sha256('alice'));
        SELECT fedis.provision_owner('bob@one.test','bob',sha256('bob'));
        UPDATE fedis.users SET state='active',handoff_digest=NULL,handoff_expires_at=NULL;
        INSERT INTO fedis.account_memberships(account_id,user_id,role)
        SELECT a.account_id,b.user_id,'editor' FROM fedis.account_memberships a
        CROSS JOIN fedis.account_memberships b WHERE a.id<b.id;
        INSERT INTO fedis.membership_permissions SELECT id,'read_direct',true FROM fedis.account_memberships WHERE role='editor';
        INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
        SELECT sha256(convert_to(lpad(i::text,64,'0'),'UTF8')),sha256(convert_to(i::text,'UTF8')),m.id,a.id,
        a.grant_generation,'https://app.test',ARRAY[CASE WHEN i=3 THEN 'read' ELSE 'push' END]
        FROM fedis.account_memberships m JOIN fedis.oauth_applications a ON a.id>0 CROSS JOIN generate_series(1,3) i WHERE m.role='editor';")
        .execute(&mut db).await?;
    let instance = Instance {
        pool,
        domain: "one.test".into(),
        shutdown: tokio::sync::watch::channel(()).1,
        live: Default::default(),
        passwords: Default::default(),
        recovery: recovery::Service::new(Default::default()),
        totp: totp::Service::new(None),
        passkeys: passkey::Service::new("one.test", Default::default()).unwrap(),
        registrations: Default::default(),
        sessions: Default::default(),
        uses: Default::default(),
    };
    Ok((cluster, db, instance))
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn grant_and_revision() -> Result<(), sqlx::Error> {
    let (_cluster, mut db, instance) = database_fixture().await?;
    let (service, device) = fixture();
    let call = async |token: u8, method: Method, body: Value, status: u16| {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {token:064x}").parse().unwrap(),
        );
        headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
        let res = handle(
            State(instance.clone()),
            Extension(service.clone()),
            method,
            headers,
            body.to_string().into(),
        )
        .await
        .unwrap_or_else(|e| e);
        assert_eq!(res.status(), status);
        assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
        serde_json::from_slice::<Value>(
            &axum::body::to_bytes(res.into_body(), 16384).await.unwrap(),
        )
        .unwrap()
    };
    // M8-15. Exercise the mobile request layouts against the isolated handler.
    let ios = json!({"subscription":device,"data":{"policy":"followed","alerts":{"mention":true}}});
    let registered = call(1, Method::POST, ios, 200).await;
    assert_eq!(registered["policy"], "followed");
    assert_eq!(registered["alerts"]["mention"], true);
    let mut android =
        json!({"subscription":device,"policy":"followed","data":{"alerts":{"mention":true}}});
    android["subscription"]["standard"] = json!(false);
    call(1, Method::POST, android.clone(), 422).await;
    android["subscription"]["standard"] = json!(true);
    let registered = call(1, Method::POST, android.clone(), 200).await;
    assert_eq!(registered["policy"], "followed");
    android["data"]["policy"] = json!("all");
    call(1, Method::POST, android.clone(), 422).await;
    assert_eq!(registered, call(1, Method::GET, json!({}), 200).await);

    android.as_object_mut().unwrap().remove("subscription");
    call(1, Method::PUT, android.clone(), 422).await;
    call(
        1,
        Method::PUT,
        json!({"data":{"alerts":{"mention":true}}}),
        422,
    )
    .await;
    assert_eq!(registered, call(1, Method::GET, json!({}), 200).await);
    android["data"].as_object_mut().unwrap().remove("policy");
    android["policy"] = json!("none");
    assert_eq!(
        call(1, Method::PUT, android.clone(), 200).await["policy"],
        "none"
    );
    android["policy"] = json!("followed");
    call(1, Method::PUT, android, 200).await;
    assert_eq!(registered, call(1, Method::GET, json!({}), 200).await);

    // Keep the same sender and recipient. Only the follow changes eligibility.
    sqlx::raw_sql("INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,source_text,content_html,audience)
        SELECT 65536,id,'https://one.test/secret','https://one.test/secret',now(),now(),'private text','attachment','direct'
        FROM fedis.accounts WHERE username='bob';
        INSERT INTO fedis.post_recipients(post_id,account_id,mentioned) SELECT 65536,id,true FROM fedis.accounts WHERE username='alice';")
        .execute(&mut db).await?;
    for expected in [0_i64, 1] {
        if expected == 1 {
            sqlx::query("INSERT INTO fedis.local_follows(follower,followed,active)
                SELECT r.account_id,p.author_id,true FROM fedis.posts p JOIN fedis.post_recipients r ON r.post_id=p.id")
                .execute(&mut db).await?;
        }
        sqlx::query("INSERT INTO fedis.notifications(recipient_id,kind,source_event_id,sender_id,post_id)
            SELECT r.account_id,'mention',r.mention_event+$1,p.author_id,p.id FROM fedis.posts p JOIN fedis.post_recipients r ON r.post_id=p.id")
            .bind(expected).execute(&mut db).await?;
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.push_attempts")
                .fetch_one(&mut db)
                .await?,
            expected
        );
    }
    let post = json!({"subscription":device});
    call(3, Method::POST, post.clone(), 403).await;
    let first = call(1, Method::POST, post.clone(), 200).await;
    call(2, Method::GET, json!({}), 404).await;
    call(2, Method::POST, post.clone(), 200).await;
    let second = call(1, Method::POST, post.clone(), 200).await;
    let updated = call(
        1,
        Method::PUT,
        json!({"data":{"alerts":{"mention":true},"policy":"follower"}}),
        200,
    )
    .await;
    assert_eq!(updated["policy"], "follower");
    assert_eq!(updated["id"], second["id"]);
    assert_eq!(updated["alerts"]["mention"], true);
    assert_eq!(updated, call(1, Method::GET, json!({}), 200).await);
    let key = Sha256::digest(format!("{:064x}", 1));
    let worker = async |op: &str, row: &Value| {
        sqlx::query_scalar::<_, i32>("SELECT code FROM fedis.push_subscription($1,$2,expected=>$3)")
            .bind(key.as_slice())
            .bind(op)
            .bind(row["id"].as_str().unwrap().parse::<i64>().unwrap())
            .fetch_one(&instance.pool)
            .await
            .unwrap()
    };
    assert_eq!(worker("attempt", &first).await, 404);
    assert_eq!(worker("retire", &first).await, 404);
    assert_eq!(worker("attempt", &second).await, 200);
    call(1, Method::DELETE, json!({}), 200).await;
    let third = call(1, Method::POST, post, 200).await;
    assert_eq!(worker("attempt", &second).await, 404);
    assert_eq!(worker("retire", &second).await, 404);
    assert_eq!(worker("attempt", &third).await, 200);
    sqlx::query("SELECT fedis.revoke_app_token('client',$1)")
        .bind(key.as_slice())
        .execute(&mut db)
        .await?;
    assert_eq!(worker("attempt", &third).await, 401);
    call(2, Method::GET, json!({}), 200).await;
    sqlx::query("DELETE FROM fedis.account_memberships WHERE role='editor'")
        .execute(&mut db)
        .await?;
    call(2, Method::GET, json!({}), 401).await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.push_subscriptions")
            .fetch_one(&mut db)
            .await?,
        0
    );
    Ok(())
}

#[test]
fn offer_in_instance_discovery() {
    let mut configuration = json!({"urls":{}});
    Offer(None).describe(&mut configuration);
    assert_eq!(configuration, json!({"urls":{}}));
    Offer(Some("key".into())).describe(&mut configuration);
    assert_eq!(
        configuration,
        json!({"urls":{},"vapid":{"public_key":"key"}})
    );
}

#[test]
fn ambiguous_json_policy() {
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
    for raw in [
        r#"{"policy":"none","policy":"all"}"#,
        r#"{"data":{"policy":"none","policy":"all"}}"#,
        r#"{"data":{"policy":"none"},"data":{}}"#,
        r#"{"policy":null}"#,
    ] {
        assert_eq!(
            input(&headers, raw.as_bytes()).and_then(|v| preferences(&v, "POST")),
            Err(BAD)
        );
    }
}

#[test]
fn nested_form() {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        "application/x-www-form-urlencoded".parse().unwrap(),
    );
    for raw in [
        "policy=none&policy=all",
        "data[policy]=none&data[policy]=all",
        "policy=all&data[policy]=none",
        "policy=none&data[policy]=all",
        "policy=bad",
    ] {
        assert_eq!(
            input(&headers, raw.as_bytes()).and_then(|v| preferences(&v, "POST")),
            Err(BAD)
        );
    }
    for raw in ["policy=followed", "policy=followed&data[policy]=followed"] {
        let v = input(&headers, raw.as_bytes()).unwrap();
        assert_eq!(preferences(&v, "PUT").unwrap()["policy"], "followed");
    }
    let body = input(
        &headers,
        b"subscription[standard]=1&data[alerts][mention]=false&data[policy]=followed",
    )
    .unwrap();
    assert_eq!(body["subscription"]["standard"], true);
    assert_eq!(
        preferences(&body, "POST").unwrap(),
        json!({"alerts":{"mention":false},"policy":"followed"})
    );
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn staff_push_is_private_and_checks_withdrawal() -> Result<(), sqlx::Error> {
    let (_cluster, mut db, instance) = database_fixture().await?;
    let receiver = crate::outbound::tests::Fixture::start().await;
    let signing = p256::ecdsa::SigningKey::from_slice(&[42; 32]).unwrap();
    let public = URL_SAFE_NO_PAD.encode(signing.verifying_key().to_sec1_point(false).as_bytes());
    let sender = delivery::Sender {
        service: Service {
            keys: Some((XChaCha20Poly1305::new(&[1; 32].into()), public)),
            transport: receiver.transport,
        },
        signing,
    };
    sqlx::raw_sql("INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
        SELECT sha256(convert_to(lpad('4',64,'0'),'UTF8')),sha256('4'),m.id,a.id,a.grant_generation,'https://app.test',ARRAY['push']
        FROM fedis.account_memberships m JOIN fedis.oauth_applications a ON a.id>0 WHERE m.id=1;
        SELECT fedis.set_staff(user_id,id,ARRAY['instance_admin'],ARRAY['instance'])
        FROM fedis.account_memberships WHERE role='editor';").execute(&mut db).await?;

    let (key, auth) = ece::generate_keypair_and_auth_secret().unwrap();
    for (i, path) in [(1, "appointed"), (4, "teammate")] {
        let digest = Sha256::digest(format!("{i:064x}"));
        let (sealed, origin) = sender.service.seal(&digest, json!({
            "standard":true,"endpoint":format!("https://peer.test/{path}"),
            "keys":{"auth":URL_SAFE_NO_PAD.encode(auth),"p256dh":URL_SAFE_NO_PAD.encode(key.pub_as_raw().unwrap())}
        })).await.unwrap();
        let result: i32 = sqlx::query_scalar(
            "SELECT code FROM fedis.push_subscription($1,'POST',$2,
            '{\"policy\":\"all\",\"alerts\":{\"admin.report\":true,\"admin.sign_up\":true}}')",
        )
        .bind(digest.as_slice())
        .bind(sealed)
        .fetch_one(&instance.pool)
        .await?;
        assert_eq!(result, 200);
        sqlx::query("SELECT fedis.bind_provider(revision,$2) FROM fedis.push_subscriptions WHERE token_digest=$1")
            .bind(digest.as_slice()).bind(origin).execute(&mut db).await?;
    }
    sqlx::raw_sql("INSERT INTO fedis.reports(reporter,membership_id,target,comment,category,rules)
        SELECT b.account_id,b.id,a.account_id,'private case comment','other','[]'
        FROM fedis.account_memberships a CROSS JOIN fedis.account_memberships b WHERE a.id=1 AND b.id=2;
        SELECT fedis.queue_staff_alert('admin.sign_up',account_id,clock_timestamp()) FROM fedis.account_memberships WHERE id=2;")
        .execute(&mut db).await?;
    let apply = async |kind: &str| -> Result<(), sqlx::Error> {
        let jobs = crate::jobs::claim(&instance.pool, "one.test", kind, 1).await?;
        let [job] = jobs.as_slice() else {
            panic!("expected one staff alert job")
        };
        assert!(
            job.finish(&instance.pool, "one.test", async |tx| {
                crate::jobs::process_batch(kind, job, tx).await
            })
            .await?
        );
        Ok(())
    };
    apply("admin.report").await?;
    apply("admin.sign_up").await?;
    let pending: Vec<(i64, String, i64)> = sqlx::query_as("SELECT n.id,n.kind,s.membership_id FROM fedis.push_attempts w
        JOIN fedis.notifications n ON n.id=w.notification_id JOIN fedis.push_subscriptions s USING(revision) ORDER BY n.id")
        .fetch_all(&mut db).await?;
    assert_eq!(pending.len(), 2);
    let claim = async |db: &mut sqlx::PgConnection| {
        // The separate provider tests exercise cooldown. This fixture sends immediately.
        sqlx::query("UPDATE fedis.push_providers SET ready_at=clock_timestamp()")
            .execute(db)
            .await?;
        sqlx::query_as::<_, (i64, i64)>("SELECT job_id,generation FROM fedis.claim_jobs('push',1)")
            .fetch_one(&instance.pool)
            .await
    };
    for (id, kind, member) in pending {
        assert_eq!(member, 3);
        let (job, generation) = claim(&mut db).await?;
        sender
            .deliver(&instance.pool, "one.test", job, generation)
            .await?;
        let requests = receiver.log.requests.lock().unwrap();
        let request = requests.last().unwrap();
        assert_eq!(request.uri(), "/appointed");
        let body = ece::decrypt(&key.raw_components().unwrap(), &auth, request.body()).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({
                "notification_id":id,"notification_type":kind,"icon":"https://one.test/push/icon.svg",
                "preferred_locale":"en","title":"New notification","body":"Open Fedis to view it."
            })
        );
    }

    sqlx::query(
        "SELECT fedis.queue_staff_alert('admin.sign_up',account_id,clock_timestamp())
        FROM fedis.account_memberships WHERE id=1",
    )
    .execute(&mut db)
    .await?;
    apply("admin.sign_up").await?;
    let (job, generation) = claim(&mut db).await?;
    sqlx::query(
        "SELECT fedis.set_staff(user_id,NULL,'{}','{}') FROM fedis.account_memberships WHERE id=3",
    )
    .execute(&mut db)
    .await?;
    assert_eq!(
        sender
            .run(&instance.pool, "one.test", job, generation)
            .await
            .unwrap(),
        ("skip", 0)
    );
    assert_eq!(receiver.log.requests.lock().unwrap().len(), 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn private_alert() -> Result<(), sqlx::Error> {
    use p256::ecdsa::{Signature, SigningKey, signature::Verifier};

    let (_cluster, mut db, instance) = database_fixture().await?;
    let receiver = crate::outbound::tests::Fixture::start().await;
    let signing = SigningKey::from_slice(&[42; 32]).unwrap();
    let public = URL_SAFE_NO_PAD.encode(signing.verifying_key().to_sec1_point(false).as_bytes());
    let sender = delivery::Sender {
        service: Service {
            keys: Some((XChaCha20Poly1305::new(&[1; 32].into()), public.clone())),
            transport: receiver.transport,
        },
        signing,
    };
    let (key, auth) = ece::generate_keypair_and_auth_secret().unwrap();
    let digest = Sha256::digest(format!("{:064x}", 1));
    let (sealed,origin)=sender.service.seal(&digest,json!({"standard":true,"endpoint":"https://peer.test/device-secret",
        "keys":{"auth":URL_SAFE_NO_PAD.encode(auth),"p256dh":URL_SAFE_NO_PAD.encode(key.pub_as_raw().unwrap())}})).await.unwrap();
    let register = async || {
        sqlx::query("SELECT fedis.bind_provider(id,$3) FROM fedis.push_subscription($1,'POST',$2,'{\"policy\":\"all\",\"alerts\":{\"mention\":true}}')")
            .bind(digest.as_slice()).bind(&sealed).bind(&origin).execute(&instance.pool).await.unwrap();
    };
    // An existing sealed device has no provider digest before its first claim.
    sqlx::query("SELECT * FROM fedis.push_subscription($1,'POST',$2,'{\"policy\":\"all\",\"alerts\":{\"mention\":true}}')")
        .bind(digest.as_slice()).bind(&sealed).execute(&instance.pool).await?;
    sqlx::raw_sql("INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,source_text,content_html,audience)
        SELECT 65536,id,'https://one.test/secret','https://one.test/secret',now(),now(),'private text','attachment','direct'
        FROM fedis.accounts WHERE username='bob';
        INSERT INTO fedis.post_recipients(post_id,account_id,mentioned) SELECT 65536,id,true FROM fedis.accounts WHERE username='alice';
        INSERT INTO fedis.notifications(recipient_id,kind,source_event_id,sender_id,post_id)
        SELECT r.account_id,'mention',r.mention_event,p.author_id,p.id FROM fedis.posts p JOIN fedis.post_recipients r ON r.post_id=p.id;")
        .execute(&mut db).await?;
    let (job, generation): (i64, i64) =
        sqlx::query_as("SELECT job_id,generation FROM fedis.claim_jobs('push',1)")
            .fetch_one(&instance.pool)
            .await?;
    sender
        .deliver(&instance.pool, "one.test", job, generation)
        .await?;
    assert!(receiver.log.requests.lock().unwrap().is_empty());
    let (job, generation): (i64, i64) =
        sqlx::query_as("SELECT job_id,generation FROM fedis.claim_jobs('push',1)")
            .fetch_one(&instance.pool)
            .await?;
    let send = async || {
        sender
            .run(&instance.pool, "one.test", job, generation)
            .await
            .unwrap()
    };
    send().await;
    {
        let requests = receiver.log.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let req = &requests[0];
        assert_eq!(req.method(), Method::POST);
        assert_eq!(req.uri(), "/device-secret");
        assert_eq!(req.headers()[header::CONTENT_ENCODING], "aes128gcm");
        assert!(
            (1..=172800).contains(
                &req.headers()["ttl"]
                    .to_str()
                    .unwrap()
                    .parse::<i32>()
                    .unwrap()
            )
        );
        let jwt = req.headers()[header::AUTHORIZATION]
            .to_str()
            .unwrap()
            .strip_prefix("vapid t=")
            .unwrap()
            .strip_suffix(&format!(", k={public}"))
            .unwrap();
        let (signed, sig) = jwt.rsplit_once('.').unwrap();
        sender
            .signing
            .verifying_key()
            .verify(
                signed.as_bytes(),
                &Signature::from_slice(&decode(sig).unwrap()).unwrap(),
            )
            .unwrap();
        let claims: Value =
            serde_json::from_slice(&decode(signed.split_once('.').unwrap().1).unwrap()).unwrap();
        assert_eq!(claims["aud"], "https://peer.test");
        let body = ece::decrypt(&key.raw_components().unwrap(), &auth, req.body()).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            serde_json::from_str::<Value>(include_str!(
                "../../docs/experiments/notification-mention.json"
            ))
            .unwrap()
        );
    }
    for change in [
        "INSERT INTO fedis.mutes(muter,muted) SELECT recipient_id,sender_id FROM fedis.notifications",
        "UPDATE fedis.mutes SET hide_alerts=false;
         INSERT INTO fedis.thread_mutes SELECT recipient_id,post_id,post_id FROM fedis.notifications",
        "DELETE FROM fedis.thread_mutes; INSERT INTO fedis.notification_dismissals SELECT id,1 FROM fedis.account_memberships WHERE role='editor'",
        "DELETE FROM fedis.notification_dismissals; UPDATE fedis.push_subscriptions SET preferences='{\"policy\":\"follower\",\"alerts\":{\"mention\":true}}'",
        "UPDATE fedis.push_subscriptions SET preferences='{\"policy\":\"all\",\"alerts\":{\"mention\":false}}'",
    ] {
        sqlx::raw_sql(change).execute(&mut db).await?;
        send().await;
    }
    register().await;
    send().await;
    sqlx::query("SELECT fedis.finish_push($1,$2,'gone',0)")
        .bind(job)
        .bind(generation)
        .execute(&instance.pool)
        .await?;
    sqlx::query("UPDATE fedis.push_providers SET ready_at=now()")
        .execute(&mut db)
        .await?;
    sqlx::query(
        "INSERT INTO fedis.notifications(recipient_id,kind,source_event_id,sender_id,post_id)
        SELECT recipient_id,kind,source_event_id+1,sender_id,post_id FROM fedis.notifications",
    )
    .execute(&mut db)
    .await?;
    let (job, generation): (i64, i64) =
        sqlx::query_as("SELECT job_id,generation FROM fedis.claim_jobs('push',1)")
            .fetch_one(&instance.pool)
            .await?;
    sqlx::query("UPDATE fedis.membership_permissions SET allowed=false")
        .execute(&mut db)
        .await?;
    sender
        .run(&instance.pool, "one.test", job, generation)
        .await
        .unwrap();
    assert_eq!(receiver.log.requests.lock().unwrap().len(), 1);
    Ok(())
}

/// A bearer of the web client lasts an hour. The signed-in browser and the
/// chosen profile own the subscription.
#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn browser_subscription() -> Result<(), sqlx::Error> {
    let (_cluster, mut db, instance) = database_fixture().await?;
    let receiver = crate::outbound::tests::Fixture::start().await;
    let signing = p256::ecdsa::SigningKey::from_slice(&[42; 32]).unwrap();
    let public = URL_SAFE_NO_PAD.encode(signing.verifying_key().to_sec1_point(false).as_bytes());
    let service = || Service {
        keys: Some((XChaCha20Poly1305::new(&[1; 32].into()), public.clone())),
        transport: receiver.transport.clone(),
    };
    let sender = delivery::Sender {
        service: service(),
        signing,
    };
    let service = Arc::new(service());
    let (key, auth) = ece::generate_keypair_and_auth_secret().unwrap();
    let p256dh = URL_SAFE_NO_PAD.encode(key.pub_as_raw().unwrap());
    let auth_key = URL_SAFE_NO_PAD.encode(auth);

    // Bob acts for his own profile and, as an editor, for Alice.
    sqlx::raw_sql(
        "INSERT INTO fedis.browser_grants(digest,user_id,idle_until,ends_at)
        SELECT sha256(web),m.user_id,now()+interval '1 day',now()+interval '1 day'
        FROM fedis.account_memberships m, unnest(ARRAY['laptop','phone']::bytea[]) web
        WHERE role='editor'",
    )
    .execute(&mut db)
    .await?;
    let [team, own]: [i64; 2] = sqlx::query_scalar(
        "SELECT m.id FROM fedis.account_memberships m WHERE user_id=(SELECT user_id
            FROM fedis.account_memberships WHERE role='editor') ORDER BY role",
    )
    .fetch_all(&mut db)
    .await?
    .try_into()
    .unwrap();
    let count = std::cell::Cell::new(100);
    let open = async |web: &str, member: i64| {
        count.set(count.get() + 1);
        let bearer = format!("{:064x}", count.get());
        sqlx::query("SELECT * FROM fedis.open_browser($1,$2,$3)")
            .bind(Sha256::digest(web).as_slice())
            .bind(member)
            .bind(Sha256::digest(&bearer).as_slice())
            .execute(&instance.pool)
            .await
            .unwrap();
        bearer
    };
    let call = async |bearer: &str, method: Method, body: Value, status: u16| {
        let headers = [
            (header::AUTHORIZATION, format!("Bearer {bearer}")),
            (header::CONTENT_TYPE, "application/json".into()),
        ];
        let headers = headers.map(|(name, value)| (name, value.parse().unwrap()));
        let reply = handle(
            State(instance.clone()),
            Extension(service.clone()),
            method,
            headers.into_iter().collect(),
            body.to_string().into(),
        )
        .await
        .unwrap_or_else(|e| e);
        assert_eq!(reply.status(), status);
        let body = axum::body::to_bytes(reply.into_body(), 16384)
            .await
            .unwrap();
        serde_json::from_slice::<Value>(&body).unwrap()["id"]
            .as_str()
            .map(|id| id.parse::<i64>().unwrap())
    };
    let device = |path: &str| {
        json!({"data":{"policy":"all","alerts":{"mention":true}},
            "subscription":{"standard":true,"endpoint":format!("https://peer.test/{path}"),
                "expirationTime":null,"keys":{"auth":auth_key,"p256dh":p256dh}}})
    };

    // Each profile and each browser has its own. The next bearer finds it again.
    let first = open("laptop", team).await;
    let laptop = call(&first, Method::POST, device("laptop"), 200).await;
    call(&open("laptop", own).await, Method::GET, json!({}), 404).await;
    let other = call(
        &open("laptop", own).await,
        Method::POST,
        device("laptop"),
        200,
    )
    .await;
    call(&open("phone", team).await, Method::GET, json!({}), 404).await;
    let phone = call(
        &open("phone", team).await,
        Method::POST,
        device("phone"),
        200,
    )
    .await;
    sqlx::query("UPDATE fedis.issued_tokens SET expires_at=now() WHERE grant_id IS NOT NULL")
        .execute(&mut db)
        .await?;
    call(&first, Method::GET, json!({}), 401).await;
    let next = open("laptop", team).await;
    assert_eq!(call(&next, Method::GET, json!({}), 200).await, laptop);
    assert_eq!(
        call(
            &open("laptop", own).await,
            Method::PUT,
            json!({"data":{"policy":"none"}}),
            200
        )
        .await,
        other
    );
    assert_eq!(call(&next, Method::GET, json!({}), 200).await, laptop);

    // Nobody has a bearer by now, as if every tab had been closed for long.
    sqlx::raw_sql("DELETE FROM fedis.issued_tokens WHERE grant_id IS NOT NULL;
        INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,source_text,content_html,audience)
        SELECT 65536,id,'https://one.test/secret','https://one.test/secret',now(),now(),'private text','attachment','direct'
        FROM fedis.accounts WHERE username='bob';
        INSERT INTO fedis.post_recipients(post_id,account_id,mentioned) SELECT 65536,id,true FROM fedis.accounts WHERE username='alice';")
        .execute(&mut db).await?;
    const ALERT: &str = "INSERT INTO fedis.notifications(recipient_id,kind,source_event_id,sender_id,post_id)
        SELECT r.account_id,'mention',r.mention_event+(SELECT count(*) FROM fedis.notifications),p.author_id,p.id
        FROM fedis.posts p JOIN fedis.post_recipients r ON r.post_id=p.id;
        UPDATE fedis.jobs SET generation=1,lease_until=now()+interval '1 minute' WHERE kind='push';";
    // Which subscriptions the last alert was queued for, and which may still get the first
    const READY: &str = "SELECT ARRAY(SELECT w.revision FROM fedis.push_attempts w
            WHERE w.notification_id=(SELECT max(id) FROM fedis.notifications) ORDER BY 1),
        ARRAY(SELECT w.revision FROM fedis.push_attempts w,fedis.push_attempt(w.job_id,1)
            WHERE w.notification_id=(SELECT min(id) FROM fedis.notifications) ORDER BY 1)";
    sqlx::raw_sql(ALERT).execute(&mut db).await?;
    let [laptop, phone] = [laptop, phone].map(Option::unwrap);
    let both = vec![laptop, phone];
    let ready: (Vec<i64>, Vec<i64>) = sqlx::query_as(READY).fetch_one(&mut db).await?;
    assert_eq!(ready, (both.clone(), both.clone()));

    // The browser learns which profile the alert is for and nothing about it.
    let job: i64 = sqlx::query_scalar("SELECT job_id FROM fedis.push_attempts WHERE revision=$1")
        .bind(laptop)
        .fetch_one(&mut db)
        .await?;
    sender
        .run(&instance.pool, "one.test", job, 1)
        .await
        .unwrap();
    {
        let requests = receiver.log.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].uri(), "/laptop");
        let body = ece::decrypt(&key.raw_components().unwrap(), &auth, requests[0].body());
        let mut alert: Value = serde_json::from_str(include_str!(
            "../../docs/experiments/notification-mention.json"
        ))
        .unwrap();
        alert["membership"] = json!(team.to_string());
        assert_eq!(
            serde_json::from_slice::<Value>(&body.unwrap()).unwrap(),
            alert
        );
    }

    // Whatever ends the sign-in or the membership also stops what already waits.
    for (change, left) in [
        ("SELECT", both.clone()),
        ("SELECT fedis.sign_out(NULL,sha256('laptop'))", vec![phone]),
        (
            "UPDATE fedis.browser_grants SET idle_until=now() WHERE digest=sha256('phone')",
            vec![laptop],
        ),
        (
            "UPDATE fedis.browser_grants SET ends_at=now() WHERE digest=sha256('laptop')",
            vec![phone],
        ),
        (
            "DELETE FROM fedis.account_memberships WHERE role='editor'",
            vec![],
        ),
        (
            "UPDATE fedis.accounts SET suspended=true WHERE username='alice'",
            vec![],
        ),
        (
            "UPDATE fedis.users SET state='disabled' WHERE email='bob@one.test'",
            vec![],
        ),
        // The browser stays signed in, but this alert is about a private mention.
        (
            "UPDATE fedis.membership_permissions SET allowed=false",
            vec![],
        ),
    ] {
        use sqlx::Connection;
        let mut tx = db.begin().await?;
        sqlx::raw_sql(change).execute(&mut *tx).await?;
        sqlx::raw_sql(ALERT).execute(&mut *tx).await?;
        let ready: (Vec<i64>, Vec<i64>) = sqlx::query_as(READY).fetch_one(&mut *tx).await?;
        assert_eq!(ready, (left.clone(), left), "{change}");
        tx.rollback().await?;
    }

    // Another subscription of the same browser replaces the first.
    let replaced = call(
        &open("laptop", team).await,
        Method::POST,
        device("new"),
        200,
    )
    .await;
    sqlx::raw_sql(ALERT).execute(&mut db).await?;
    let ready: (Vec<i64>, Vec<i64>) = sqlx::query_as(READY).fetch_one(&mut db).await?;
    assert_eq!(ready, (vec![phone, replaced.unwrap()], vec![phone]));
    call(&open("phone", team).await, Method::DELETE, json!({}), 200).await;
    let ready: (Vec<i64>, Vec<i64>) = sqlx::query_as(READY).fetch_one(&mut db).await?;
    // What was queued before is dropped later.
    assert_eq!(ready, (vec![phone, replaced.unwrap()], vec![]));

    // A sign-out also deletes the sealed addresses of the device.
    sqlx::query("SELECT fedis.sign_out(NULL,sha256('laptop'))")
        .execute(&mut db)
        .await?;
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM fedis.push_subscriptions")
        .fetch_one(&mut db)
        .await?;
    assert_eq!(left, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn provider_limits() -> Result<(), sqlx::Error> {
    let (_cluster, mut db, instance) = database_fixture().await?;
    sqlx::raw_sql(r#"
        INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
        SELECT sha256(convert_to(lpad(i::text,64,'0'),'UTF8')),sha256(convert_to(i::text,'UTF8')),m.id,a.id,
        a.grant_generation,'https://app.test',ARRAY['push']
        FROM fedis.account_memberships m JOIN fedis.oauth_applications a ON a.id>0 CROSS JOIN generate_series(4,19) i WHERE m.role='editor';
        INSERT INTO fedis.push_providers VALUES(sha256('slow')),(sha256('fast'));
        INSERT INTO fedis.push_subscriptions(token_digest,membership_id,sealed,preferences,provider)
        SELECT token_digest,membership_id,repeat('x',64)::bytea,'{"policy":"all","alerts":{"mention":true}}',
            CASE WHEN code_digest=sha256('1') THEN sha256('fast') ELSE sha256('slow') END
        FROM fedis.user_tokens WHERE 'push'=ANY(scopes);
    "#).execute(&mut db).await?;
    sqlx::raw_sql("INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,source_text,content_html,audience)
        SELECT 65536,id,'https://one.test/secret','https://one.test/secret',now(),now(),'private text','attachment','direct'
        FROM fedis.accounts WHERE username='bob';
        INSERT INTO fedis.post_recipients(post_id,account_id,mentioned) SELECT 65536,id,true FROM fedis.accounts WHERE username='alice';
        INSERT INTO fedis.notifications(recipient_id,kind,source_event_id,sender_id,post_id)
        SELECT r.account_id,'mention',r.mention_event,p.author_id,p.id FROM fedis.posts p JOIN fedis.post_recipients r ON r.post_id=p.id;")
        .execute(&mut db).await?;

    sqlx::query("INSERT INTO fedis.notifications(recipient_id,kind,source_event_id,sender_id,post_id)
        SELECT recipient_id,kind,source_event_id+i,sender_id,post_id FROM fedis.notifications CROSS JOIN generate_series(1,16) i")
        .execute(&mut db).await?;
    let stats:Vec<(i64,i64,bool)>=sqlx::query_as("SELECT pending,skipped,oldest_age>=interval '0' FROM fedis.push_stats WHERE pending>0 ORDER BY pending").fetch_all(&mut db).await?;
    assert_eq!(stats, [(16, 1, true), (256, 33, true)]);
    let counts:(i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM fedis.notifications),count(*) FROM fedis.live_changes WHERE event='notification'").fetch_one(&mut db).await?;
    assert_eq!(counts, (17, 17));
    let claim = || {
        sqlx::query_scalar::<_, i64>("SELECT job_id FROM fedis.claim_jobs('push',4)")
            .fetch_all(&instance.pool)
    };
    let first = claim().await?;
    assert_eq!(first.len(), 2);
    sqlx::query("UPDATE fedis.push_providers SET ready_at=now()")
        .execute(&mut db)
        .await?;
    assert!(claim().await?.is_empty());
    let slow: i64 = sqlx::query_scalar(
        "SELECT job_id FROM fedis.push_attempts WHERE job_id=ANY($1) AND provider=sha256('slow')",
    )
    .bind(&first)
    .fetch_one(&mut db)
    .await?;
    let fast = *first.iter().find(|id| **id != slow).unwrap();
    let finish = async |job: i64, result: &str, delay: i32| {
        sqlx::query_scalar::<_, bool>("SELECT fedis.finish_push($1,1,$2,$3)")
            .bind(job)
            .bind(result)
            .bind(delay)
            .fetch_one(&instance.pool)
            .await
    };
    assert!(finish(fast, "sent", 0).await?);
    let next = claim().await?;
    assert_eq!(next.len(), 1);
    assert!(finish(slow, "limited", 90).await?);
    assert!(!finish(slow, "gone", 0).await?);
    assert!(sqlx::query_scalar::<_,bool>("SELECT throttles=1 AND ready_at>now()+interval '85 seconds' FROM fedis.push_stats WHERE provider=sha256('slow')").fetch_one(&mut db).await?);
    assert!(claim().await?.is_empty());
    sqlx::query("UPDATE fedis.push_providers SET ready_at=now()")
        .execute(&mut db)
        .await?;
    let other = claim().await?[0];
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT count(DISTINCT revision)=2 FROM fedis.push_attempts WHERE job_id IN ($1,$2)"
        )
        .bind(slow)
        .bind(other)
        .fetch_one(&mut db)
        .await?
    );
    assert!(finish(other, "retry", 172800).await?);
    assert!(finish(next[0], "gone", 0).await?);
    sqlx::raw_sql("UPDATE fedis.notifications SET created_at=now()-interval '49 hours'; UPDATE fedis.push_providers SET ready_at=now()").execute(&mut db).await?;
    assert!(claim().await?.is_empty());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.push_attempts")
            .fetch_one(&mut db)
            .await?,
        0
    );
    Ok(())
}
