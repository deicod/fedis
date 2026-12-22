use super::*;
use actpub_httpsig::{
    CavageSigner, Component, Rfc9421Signer, RsaBits, SigningKey, content_digest_header,
    sha256_digest_header,
};
use serde_json::json;
use std::time::{SystemTime, UNIX_EPOCH};

const ACTOR: &str = "https://peer.test/users/bob";
const KID: &str = "https://peer.test/users/bob#key";
const FETCH: &str = "/users/alice?q=%2F";
const BODY: &[u8] = br#"{"@context":"https://contexts.test/evil","type":"Follow","id":"https://peer.test/f/1","actor":"https://peer.test/users/bob","object":"https://local.test/users/alice","to":["https://local.test/users/alice"]}"#;

fn signed(
    key: &SigningKey,
    kid: &str,
    path: &str,
    modern: bool,
    time: SystemTime,
) -> http::Request<Bytes> {
    signed_body(key, kid, path, modern, time, BODY)
}

fn signed_body(
    key: &SigningKey,
    kid: &str,
    path: &str,
    modern: bool,
    time: SystemTime,
    body: &[u8],
) -> http::Request<Bytes> {
    let post = path.ends_with("inbox");
    let mut builder = http::Request::builder()
        .uri(path)
        .header("host", "local.test")
        .header("date", httpdate::fmt_http_date(time));
    let mut components = vec![Component::Method, Component::TargetUri];
    let mut names = vec!["host", "date", "(request-target)"];
    if post {
        builder = builder
            .method("POST")
            .header("content-type", "application/activity+json");
        if modern {
            components.push(Component::Header("content-digest".into()));
            builder = builder.header("content-digest", content_digest_header(body));
        } else {
            names.push("digest");
            builder = builder.header("digest", sha256_digest_header(body));
        }
    }
    let mut request = builder
        .body(if post {
            Bytes::copy_from_slice(body)
        } else {
            Bytes::new()
        })
        .unwrap();
    if modern {
        Rfc9421Signer::new(key, kid)
            .with_components(components)
            .with_created(time.duration_since(UNIX_EPOCH).unwrap().as_secs() as i64)
            .sign(&mut request)
            .unwrap();
    } else {
        CavageSigner::new(key, kid)
            .with_headers(names)
            .sign(&mut request)
            .unwrap();
    }
    request
}

async fn send(address: SocketAddr, request: http::Request<Bytes>) -> u16 {
    let stream = TcpStream::connect(address).await.unwrap();
    let (mut client, connection) = http1::handshake(TokioIo::new(stream)).await.unwrap();
    tokio::spawn(connection);
    let response = client.send_request(request.map(Full::new)).await.unwrap();
    assert_eq!(response.headers()["cache-control"], "no-store");
    let status = response.status().as_u16();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    if status == 200 {
        let doc: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(doc["id"], "https://local.test/users/alice");
        assert_eq!(doc["manuallyApprovesFollowers"], true);
    } else {
        assert!(body.is_empty());
    }
    status
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn incoming_proofs_and_rotation() {
    let _guard = TEST_SIGNER.lock().await;
    let (_cluster, mut admin, pool) = local_database().await;
    sqlx::raw_sql(
        "SELECT fedis.provision_owner('alice@local.test','alice',repeat('x',32)::bytea);
        UPDATE fedis.users SET state='active',handoff_digest=NULL,handoff_expires_at=NULL;
        UPDATE fedis.accounts SET locked=true;",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    let old = SigningKey::generate_rsa(RsaBits::Rsa2048).unwrap();
    let new = SigningKey::generate_rsa(RsaBits::Rsa2048).unwrap();
    sqlx::query(
        "SELECT fedis.cache_actor($1,'bob','peer.test',$2,$3,'https://peer.test/inbox',null)",
    )
    .bind(ACTOR)
    .bind(KID)
    .bind(old.verifying_key().to_pem())
    .execute(&pool)
    .await
    .unwrap();
    let Fixture { transport, log } = Fixture::start().await;
    let policy = transport.policy.clone();
    let app = crate::incoming::router(pool, "local.test".into(), [1; 32].into(), true, transport);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let check = |request| send(address, request);
    let now = SystemTime::now();
    let mut large = signed(&old, KID, "/inbox", true, now);
    *large.body_mut() = vec![0; MAX_BODY + 1].into();
    assert_eq!(check(large).await, 413);
    for modern in [false, true] {
        let mut stale = signed(&old, KID, FETCH, modern, now - Duration::from_secs(600));
        if modern {
            stale
                .headers_mut()
                .insert("date", httpdate::fmt_http_date(now).parse().unwrap());
        }
        assert_eq!(check(stale).await, 401);
        let mut wrong_host = signed(&old, KID, FETCH, modern, now);
        wrong_host
            .headers_mut()
            .insert("host", HeaderValue::from_static("evil.test"));
        assert_eq!(check(wrong_host).await, 401);
        let mut duplicate = signed(&old, KID, FETCH, modern, now);
        duplicate
            .headers_mut()
            .append("signature", HeaderValue::from_static("bad"));
        assert_eq!(check(duplicate).await, 401);
        let mut body = signed(&old, KID, "/inbox", modern, now);
        *body.body_mut() = Bytes::from_static(b"changed");
        assert_eq!(check(body).await, 401);
        let mut uncovered = signed(&old, KID, "/inbox", modern, now);
        if modern {
            Rfc9421Signer::new(&old, KID)
                .with_components(vec![Component::Method, Component::TargetUri])
                .with_created(now.duration_since(UNIX_EPOCH).unwrap().as_secs() as i64)
                .sign(&mut uncovered)
                .unwrap();
        } else {
            CavageSigner::new(&old, KID)
                .with_headers(["host", "date", "(request-target)"])
                .sign(&mut uncovered)
                .unwrap();
        }
        assert_eq!(check(uncovered).await, 401);
    }
    assert!(log.dials.lock().unwrap().is_empty());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.actor_keys")
            .fetch_one(&mut admin)
            .await
            .unwrap(),
        0
    );
    for modern in [false, true] {
        assert_eq!(check(signed(&old, KID, FETCH, modern, now)).await, 200);
        assert_eq!(check(signed(&old, KID, "/inbox", modern, now)).await, 202);
    }
    assert!(log.requests.lock().unwrap().is_empty());
    for path in ["/actor/inbox", "/users/alice/inbox"] {
        assert_eq!(check(signed(&old, KID, path, true, now)).await, 202);
    }
    assert_eq!(
        check(signed(&old, KID, "/users/nobody/inbox", false, now)).await,
        404
    );
    for body in [
        String::from_utf8_lossy(BODY).replace("Follow", "Unknown"),
        String::from_utf8_lossy(BODY).replace("Follow\"", "Follow\",\"type\":\"Follow\""),
    ] {
        assert_eq!(
            check(signed_body(
                &old,
                KID,
                "/inbox",
                false,
                now,
                body.as_bytes()
            ))
            .await,
            400
        );
    }
    // Fail at commit after both writes have run.
    sqlx::raw_sql(
        "CREATE FUNCTION fail_job() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN RAISE EXCEPTION 'failure'; END $$;
        CREATE CONSTRAINT TRIGGER fail_job AFTER INSERT ON fedis.jobs DEFERRABLE INITIALLY DEFERRED
        FOR EACH ROW EXECUTE FUNCTION fail_job()",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    assert_eq!(check(signed(&old, KID, "/inbox", false, now)).await, 503);
    sqlx::query("DROP TRIGGER fail_job ON fedis.jobs")
        .execute(&mut admin)
        .await
        .unwrap();
    type Envelope = (String, String, String, Vec<u8>, Option<String>);
    let rows: Vec<Envelope> = sqlx::query_as(
        "SELECT sender,key_id,target,body,kind FROM fedis.inbox i LEFT JOIN fedis.jobs j ON i.id=j.work_id ORDER BY i.id")
        .fetch_all(&mut admin).await.unwrap();
    assert_eq!(rows.len(), 4);
    for (row, path) in
        rows.into_iter()
            .zip(["/inbox", "/inbox", "/actor/inbox", "/users/alice/inbox"])
    {
        assert_eq!(
            row,
            (
                ACTOR.into(),
                KID.into(),
                format!("https://local.test{path}"),
                BODY.to_vec(),
                Some("inbox".into())
            )
        );
    }
    assert!(log.dials.lock().unwrap().is_empty());
    sqlx::query(
        "INSERT INTO fedis.inbox(sender,key_id,target,body)
                 SELECT 'test','test','test','{}' FROM generate_series(5,4096)",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    assert_eq!(check(signed(&old, KID, "/inbox", false, now)).await, 503);
    sqlx::query("DELETE FROM fedis.inbox WHERE sender='test'")
        .execute(&mut admin)
        .await
        .unwrap();
    let publish = |path: &str, owner: &str| {
        let id = format!("https://peer.test{path}");
        let document = json!({
            "id":id, "type":"Person", "preferredUsername":"bob",
            "inbox":"https://peer.test/inbox",
            "publicKey":{"id":format!("{id}#key"), "owner":owner,
                "publicKeyPem":new.verifying_key().to_pem()}
        });
        log.documents
            .lock()
            .unwrap()
            .insert(path.to_owned(), ("application/activity+json", document));
    };
    publish("/users/bob", ACTOR);
    let rotated = signed(&new, KID, FETCH, true, now);
    let (a, b) = tokio::join!(check(rotated.clone()), check(rotated.clone()));
    assert_eq!((a, b), (200, 200));
    assert_eq!(check(signed(&old, KID, FETCH, false, now)).await, 401);
    let mut changed = rotated.clone();
    *changed.uri_mut() = "/users/alice?q=/".parse().unwrap();
    assert_eq!(check(changed).await, 401);
    let mut changed = signed(&new, KID, "/inbox", false, now);
    *changed.uri_mut() = "/users/alice/inbox".parse().unwrap();
    assert_eq!(check(changed).await, 401);
    assert_eq!(log.requests.lock().unwrap().len(), 1);
    assert!(
        log.requests.lock().unwrap()[0]
            .headers()
            .contains_key("signature")
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT public_pem FROM fedis.remote_actors")
            .fetch_one(&mut admin)
            .await
            .unwrap(),
        new.verifying_key().to_pem().replace("\r\n", "\n")
    );

    publish("/other", ACTOR);
    let other = signed(&new, "https://peer.test/other#key", "/inbox", false, now);
    assert_eq!(check(other.clone()).await, 401);
    assert_eq!(check(other).await, 401);
    assert_eq!(log.requests.lock().unwrap().len(), 2);
    publish("/first", "https://peer.test/first");
    // A forged first request must not lock out the owner of the fetched key.
    assert_eq!(
        check(signed(
            &old,
            "https://peer.test/first#key",
            "/inbox",
            true,
            now
        ))
        .await,
        401
    );
    assert_eq!(
        check(signed(
            &new,
            "https://peer.test/first#key",
            "/inbox",
            true,
            now
        ))
        .await,
        202
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.accounts")
            .fetch_one(&mut admin)
            .await
            .unwrap(),
        2
    );
    policy
        .write()
        .unwrap()
        .set(
            "peer.test",
            Some(Restrictions {
                severity: Severity::Suspend,
                ..Default::default()
            }),
        )
        .unwrap();
    assert_eq!(check(rotated.clone()).await, 401);
    policy.write().unwrap().set("peer.test", None).unwrap();
    sqlx::query("UPDATE fedis.accounts SET suspended=true WHERE kind='remote'")
        .execute(&mut admin)
        .await
        .unwrap();
    assert_eq!(check(rotated).await, 401);
    assert_eq!(log.requests.lock().unwrap().len(), 3);
}
