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

async fn fetch(address: SocketAddr, request: http::Request<Bytes>) -> (u16, Bytes) {
    let stream = TcpStream::connect(address).await.unwrap();
    let (mut client, connection) = http1::handshake(TokioIo::new(stream)).await.unwrap();
    tokio::spawn(connection);
    let response = client.send_request(request.map(Full::new)).await.unwrap();
    assert_eq!(response.headers()["cache-control"], "no-store");
    let status = response.status().as_u16();
    if status == 200 {
        assert_eq!(
            response.headers()["content-type"],
            "application/activity+json"
        );
    }
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, body)
}

async fn send(address: SocketAddr, request: http::Request<Bytes>) -> u16 {
    let (status, body) = fetch(address, request).await;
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
async fn gotosocial_actor_handshake() {
    let _guard = TEST_SIGNER.lock().await;
    let (_cluster, mut admin, pool) = local_database().await;
    let fixture = Fixture::start().await;
    let key = SigningKey::generate_rsa(RsaBits::Rsa2048).unwrap();
    let actor = "https://peer.test/users/peer.test";
    let kid = format!("{actor}/main-key");
    let stub = json!({"id":actor,"type":"Application","preferredUsername":"peer.test",
        "publicKey":{"id":kid,"owner":actor,"publicKeyPem":key.verifying_key().to_pem()}});
    fixture.log.documents.lock().unwrap().insert(
        "/users/peer.test/main-key".into(),
        ("application/activity+json", stub.clone()),
    );
    let app = crate::incoming::router(
        pool,
        "local.test".into(),
        [1; 32].into(),
        true,
        fixture.transport.clone(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    // GoToSocial labels RSA-SHA256 as hs2019 and signs these three headers.
    let callback = |id: &str| {
        let mut req = signed(&key, id, "/actor", false, SystemTime::now());
        CavageSigner::new(&key, id)
            .with_headers(["(request-target)", "host", "date"])
            .sign(&mut req)
            .unwrap();
        let sig = req.headers()["signature"]
            .to_str()
            .unwrap()
            .replace("rsa-sha256", "hs2019");
        req.headers_mut().insert("signature", sig.parse().unwrap());
        req
    };
    for bad in [
        "https://peer.test/users/peer.test/main-key?x",
        "https://peer.test/users/sub/name/main-key",
        "https://local.test/users/jo/main-key",
        "https://peer.test/users/jo%2Fname/main-key",
    ] {
        assert_eq!(fetch(address, callback(bad)).await.0, 401);
    }
    for path in ["/inbox", "/users/alice", "/users/alice/statuses/1"] {
        assert_eq!(
            fetch(address, signed(&key, &kid, path, false, SystemTime::now()))
                .await
                .0,
            401
        );
    }
    assert!(fixture.log.requests.lock().unwrap().is_empty());
    let pending = fixture.send(
        "https://peer.test/stall",
        Request::SignedGet {
            signer: Signer::fixture(),
        },
    );
    tokio::select! {
        result = pending => panic!("unexpected response: {result:?}"),
        () = async {
            fixture.log.stalled.notified().await;
            let (code, body) = fetch(address, callback(&kid)).await;
            assert_eq!(code, 200);
            let doc: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(doc["publicKey"]["owner"], "https://local.test/actor");
        } => {}
    }
    assert_eq!(fetch(address, callback(&kid)).await.0, 200);
    {
        let log = fixture.log.requests.lock().unwrap();
        assert_eq!(log.len(), 2);
        assert_eq!(log[1].uri(), "/users/peer.test/main-key");
        for request in &*log {
            assert_eq!(
                request.headers()[header::USER_AGENT],
                concat!("Fedis/", env!("CARGO_PKG_VERSION"))
            );
            assert!(request.headers().contains_key("signature"));
        }
    }
    let wrong = SigningKey::generate_rsa(RsaBits::Rsa2048).unwrap();
    assert_eq!(
        fetch(
            address,
            signed(&wrong, &kid, "/actor", false, SystemTime::now())
        )
        .await
        .0,
        401
    );
    for (name, field) in [
        ("actor", "/id"),
        ("owner", "/publicKey/owner"),
        ("key", "/publicKey/id"),
        ("name", "/preferredUsername"),
    ] {
        let identity = format!("https://peer.test/users/{name}");
        let k = format!("{identity}/main-key");
        let mut doc = stub.clone();
        doc["id"] = json!(identity);
        doc["preferredUsername"] = json!(name);
        doc["publicKey"]["owner"] = json!(identity);
        doc["publicKey"]["id"] = json!(k);
        *doc.pointer_mut(field).unwrap() = json!("https://peer.test/users/other");
        fixture.log.documents.lock().unwrap().insert(
            format!("/users/{name}/main-key"),
            ("application/activity+json", doc),
        );
        assert_eq!(fetch(address, callback(&k)).await.0, 401);
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.remote_actors")
            .fetch_one(&mut admin)
            .await
            .unwrap(),
        0
    );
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
                Some("incoming_activity".into())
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

#[tokio::test]
#[ignore = "requires Docker with postgres:19, redis:7-alpine and Mastodon v5.0.4"]
async fn followers_create() -> Result<(), sqlx::Error> {
    use std::process::{Command, Stdio};
    let _guard = TEST_SIGNER.lock().await;
    let (_cluster, mut admin, pool) = local_database().await;
    owner(&mut admin).await?;
    let carol = "https://peer.test/users/carol#key";
    let server = "https://peer.test/actor#key";
    let mut keys = Vec::new();
    for (name, kid) in [("bob", KID), ("carol", carol), ("server", server)] {
        let key = SigningKey::generate_rsa(RsaBits::Rsa2048).unwrap();
        let id: i64 = sqlx::query_scalar(
            "SELECT fedis.cache_actor($1,$2,'peer.test',$3,$4,
                $1 || '/inbox','https://peer.test/inbox')",
        )
        .bind(kid.split_once('#').unwrap().0)
        .bind(name)
        .bind(kid)
        .bind(key.verifying_key().to_pem())
        .fetch_one(&pool)
        .await?;
        keys.push((id, kid, key));
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO fedis.inbox(sender,key_id,target,body)
         VALUES($1,$2,'https://local.test/inbox',$3) RETURNING id",
    )
    .bind(ACTOR)
    .bind(KID)
    .bind(BODY)
    .fetch_one(&mut admin)
    .await?;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT fedis.record_follow($1)")
            .bind(id)
            .fetch_one(&pool)
            .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT (fedis.local_relationship(repeat('b',32)::bytea,$1,'authorize',1,NULL)::jsonb->>'followed_by')::boolean"
        )
        .bind(keys[0].0)
        .fetch_one(&pool)
        .await?
    );
    let Fixture { transport, log } = Fixture::start().await;
    let (stop, shutdown) = tokio::sync::watch::channel(false);
    let worker = tokio::spawn(crate::jobs::run_federation_worker(
        pool.clone(),
        "local.test".into(),
        shutdown,
        transport,
        [1; 32].into(),
    ));
    let wait = async |n: usize| {
        timeout(Duration::from_secs(10), async {
            while log.requests.lock().unwrap().len() < n {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap()
    };
    wait(1).await;
    sqlx::raw_sql(
        "INSERT INTO fedis.media(account_id,uploader,kind,state,description,focus_x,focus_y)
         SELECT account_id,id,'image','ready','cloud',0,1 FROM fedis.account_memberships;
         INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type,width,height)
         VALUES('d'||repeat('1',64),1,1,'full',80,'image/png',4,3),
               ('d'||repeat('2',64),1,1,'preview',80,'image/png',4,3);"
    ).execute(&mut admin).await?;
    let post: i64 = sqlx::query_scalar(
        "SELECT fedis.publish(repeat('b',32)::bytea,NULL,'a < b','heads up',
            true,'en','followers','{}',attachments=>'[{\"id\":1}]')",
    )
    .fetch_one(&pool)
    .await?;
    wait(2).await;
    let path = format!("/users/alice/statuses/{post}");
    let body = {
        let requests = log.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let mut bodies = Vec::new();
        for (request, target) in requests.iter().zip(["/users/bob/inbox", "/inbox"]) {
            assert_eq!(request.uri().path(), target);
            assert!(request.headers().contains_key("signature"));
            bodies.push(std::str::from_utf8(request.body()).unwrap().to_owned());
        }
        bodies
    };
    let create: serde_json::Value = serde_json::from_str(&body[1]).unwrap();
    let note = &create["object"];
    assert_eq!(create["type"], "Create");
    assert_eq!(create["actor"], "https://local.test/users/alice");
    assert_eq!(create["id"], format!("https://local.test{path}/activity"));
    assert_eq!(note["id"], format!("https://local.test{path}"));
    assert_eq!(note["type"], "Note");
    assert_eq!(note["attributedTo"], create["actor"]);
    assert_eq!(note["content"], "<p>a &lt; b</p>");
    assert_eq!(note["contentMap"]["en"], note["content"]);
    let image = &note["attachment"][0];
    assert_eq!(image["type"], "Document");
    assert_eq!(image["width"], 4);
    assert_eq!(image["focalPoint"], json!([0, 1]));
    assert_eq!(image["icon"]["url"], "https://local.test/media/1/1/preview");
    assert_eq!(note["summary"], "heads up");
    assert_eq!(note["sensitive"], true);
    for doc in [&create, note] {
        assert_eq!(
            doc["to"],
            json!(["https://local.test/users/alice/followers"])
        );
        assert_eq!(doc["cc"], json!([]));
        assert_eq!(doc["published"], note["published"]);
        assert!(doc.get("bcc").is_none());
    }
    let app = crate::incoming::router(
        pool.clone(),
        "local.test".into(),
        [1; 32].into(),
        false,
        Fixture::start().await.transport,
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let read = |i: usize| signed(&keys[i].2, keys[i].1, &path, true, SystemTime::now());
    let (status, response) = fetch(address, read(0)).await;
    assert_eq!(status, 200);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&response).unwrap(),
        *note
    );
    for request in [
        read(1),
        read(2),
        http::Request::builder()
            .uri(&path)
            .header("host", "local.test")
            .body(Bytes::new())
            .unwrap(),
    ] {
        assert_eq!(send(address, request).await, 404);
    }
    sqlx::query(
        "INSERT INTO fedis.local_follows(follower,followed,active)
        SELECT $1,id,true FROM fedis.accounts WHERE kind='local'",
    )
    .bind(keys[1].0)
    .execute(&mut admin)
    .await?;
    sqlx::query("SELECT fedis.edit_status($1,repeat('b',32)::bytea,'edited')")
        .bind(post)
        .execute(&pool)
        .await?;
    wait(3).await;
    let update: serde_json::Value = {
        let requests = log.requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert!(requests[2].headers().contains_key("signature"));
        assert_eq!(requests[2].uri().path(), "/inbox");
        serde_json::from_slice(requests[2].body()).unwrap()
    };
    assert_eq!(update["object"]["attachment"], note["attachment"]);
    assert_eq!(update["type"], "Update");
    assert_eq!(update["id"], format!("https://local.test{path}/updates/2"));
    assert_eq!(update["object"]["content"], "<p>edited</p>");
    for key in ["id", "attributedTo", "to", "cc", "published"] {
        assert_eq!(update["object"][key], note[key]);
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM fedis.delivery_recipients WHERE recipient=$1"
        )
        .bind(keys[1].0)
        .fetch_one(&mut admin)
        .await?,
        0
    );
    sqlx::query("INSERT INTO fedis.local_blocks SELECT followed,follower FROM fedis.local_follows")
        .execute(&mut admin)
        .await?;
    assert_eq!(send(address, read(0)).await, 404);
    sqlx::query("DELETE FROM fedis.local_blocks")
        .execute(&mut admin)
        .await?;
    sqlx::query("DELETE FROM fedis.local_follows")
        .execute(&mut admin)
        .await?;
    assert_eq!(send(address, read(0)).await, 404);
    sqlx::query("SELECT fedis.delete_status($1,repeat('b',32)::bytea)")
        .bind(post)
        .execute(&mut admin)
        .await?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT bool_and(payload IS NULL) FROM fedis.outbound_creates"
        )
        .fetch_one(&mut admin)
        .await?
    );

    wait(4).await;
    stop.send(true).unwrap();
    worker.await.unwrap().unwrap();
    let delete: serde_json::Value = {
        let requests = log.requests.lock().unwrap();
        assert_eq!(requests.len(), 4);
        assert!(requests[3].headers().contains_key("signature"));
        assert_eq!(requests[3].uri().path(), "/inbox");
        serde_json::from_slice(requests[3].body()).unwrap()
    };
    assert_eq!(delete["type"], "Delete");
    assert_eq!(delete["actor"], create["actor"]);
    assert_eq!(
        delete["object"],
        json!({"type":"Tombstone","id":note["id"]})
    );
    drop(_guard);
    let mut peer = Command::new("bash")
        .arg("docs/experiments/mastodon-create.sh")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = peer.stdin.take().unwrap();
    for activity in body {
        writeln!(input, "{activity}").unwrap();
    }
    writeln!(input, "{delete}").unwrap();
    drop(input);
    assert!(peer.wait().unwrap().success());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn remote_edits() -> Result<(), sqlx::Error> {
    use discovery::{Update::*, reconcile_update};
    let _guard = TEST_SIGNER.lock().await;
    let (_cluster, mut admin, pool) = local_database().await;
    let fixture = Fixture::start().await;
    let signer = Signer::fixture();
    sqlx::query("SELECT fedis.cache_actor($1,'bob','peer.test','key','pem',$1 || '/inbox',NULL)")
        .bind(ACTOR)
        .execute(&pool)
        .await?;
    owner(&mut admin).await?;
    sqlx::query(
        "INSERT INTO fedis.local_follows(follower, followed, active)
        SELECT a.id,b.id,true FROM fedis.accounts a CROSS JOIN fedis.accounts b
        WHERE a.kind='local' AND b.kind='remote'",
    )
    .execute(&mut admin)
    .await?;
    let other = "https://peer.test/users/carol";
    sqlx::query(
        "SELECT fedis.cache_actor($1,'carol','peer.test','key2','pem',$1 || '/inbox',NULL)",
    )
    .bind(other)
    .execute(&pool)
    .await?;
    let mut store = async |doc: &serde_json::Value| {
        sqlx::query_scalar::<_, i64>(
            "INSERT INTO fedis.inbox(sender,key_id,target,body)
         VALUES($1,'key','https://local.test/inbox',$2) RETURNING id",
        )
        .bind(doc["actor"].as_str().unwrap())
        .bind(doc.to_string().into_bytes())
        .fetch_one(&mut admin)
        .await
    };
    let apply = |id| reconcile_update(&pool, &fixture.transport, &signer, id);
    let mut doc = json!({"type":"Create","actor":ACTOR,"id":"https://peer.test/create",
        "object":{"type":"Note","attributedTo":ACTOR,"id":"https://peer.test/n",
        "published":"2026-01-01T00:00:00Z","content":"first","inReplyTo":"https://peer.test/late","to":[format!("{ACTOR}/followers")]}});
    let retire = async |id| {
        sqlx::query_scalar::<_, bool>("SELECT fedis.delete_note($1)")
            .bind(id)
            .fetch_one(&pool)
            .await
    };
    let mut delete = json!({"type":"Delete","actor":other,"id":"https://peer.test/d1",
                             "object":"https://peer.test/n"});
    assert!(retire(store(&delete).await?).await?);
    let create = store(&doc).await?;
    doc["type"] = "Update".into();
    doc["id"] = "https://peer.test/edit".into();
    doc["object"]["updated"] = "2026-01-02T00:00:00Z".into();
    doc["object"]["content"] = "second".into();
    let edit = store(&doc).await?;
    assert_eq!(apply(edit).await.unwrap(), Retry);
    let post: i64 = sqlx::query_scalar("SELECT fedis.import_note($1)")
        .bind(create)
        .fetch_one(&pool)
        .await?;
    let parent = async || {
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT payload::jsonb->>'in_reply_to_id'
             FROM fedis.status_lookup($1,repeat('b',32)::bytea)",
        )
        .bind(post)
        .fetch_one(&pool)
        .await
    };
    assert_eq!(parent().await?, None);
    let late = json!({"type":"Create","actor":ACTOR,"id":"https://peer.test/second-create",
        "object":{"type":"Note","attributedTo":ACTOR,"id":"https://peer.test/late",
        "content":"late parent","to":[format!("{ACTOR}/followers")]}});
    let late_id: i64 = sqlx::query_scalar("SELECT fedis.import_note($1)")
        .bind(store(&late).await?)
        .fetch_one(&pool)
        .await?;
    assert_eq!(parent().await?, Some(late_id.to_string()));
    assert_eq!(apply(edit).await.unwrap(), Applied);
    assert_eq!(apply(edit).await.unwrap(), Ignored);
    doc["id"] = "https://peer.test/other".into();
    doc["object"]["content"] = "third".into();
    for (field, value) in [
        ("updated", json!("2026-01-01T12:00:00Z")),
        ("attributedTo", json!("https://peer.test/other")),
        (
            "to",
            json!(["https://www.w3.org/ns/activitystreams#Public"]),
        ),
    ] {
        let mut bad = doc.clone();
        bad["object"][field] = value;
        assert_eq!(apply(store(&bad).await?).await.unwrap(), Ignored);
    }
    assert!(fixture.log.requests.lock().unwrap().is_empty());
    let tie = store(&doc).await?;
    let origin = |note| {
        fixture
            .log
            .documents
            .lock()
            .unwrap()
            .insert("/n".into(), ("application/activity+json", note))
    };
    origin(json!({"content":"different"}));
    assert_eq!(apply(tie).await.unwrap(), Ignored);
    origin(doc["object"].clone());
    assert_eq!(apply(tie).await.unwrap(), Applied);
    assert_eq!(apply(edit).await.unwrap(), Ignored);
    assert_eq!(apply(tie).await.unwrap(), Ignored);
    assert_eq!(fixture.log.requests.lock().unwrap().len(), 2);
    let history: String =
        sqlx::query_scalar("SELECT payload FROM fedis.status_history($1,repeat('b',32)::bytea)")
            .bind(post)
            .fetch_one(&pool)
            .await?;
    let versions: Vec<serde_json::Value> = serde_json::from_str(&history).unwrap();
    assert_eq!(
        versions
            .iter()
            .map(|v| v["content"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["<p>first</p>", "<p>second</p>", "<p>third</p>"]
    );
    // A media-only edit creates a new revision without exposing a source URL.
    doc["id"] = "https://peer.test/add-media".into();
    doc["object"]["updated"] = "2026-01-03T00:00:00Z".into();
    doc["object"]["attachment"] = json!([
        {"type":"Document","url":"http://peer.test/image"},
        {"type":"Document","url":"https://user@peer.test/image"},
        {"type":"Document","url":"https://peer.test/image","focalPoint":[2,0],
         "icon":{"type":"Image","url":"https://peer.test/small"}}
    ]);
    assert_eq!(apply(store(&doc).await?).await.unwrap(), Applied);
    use sqlx::Connection;
    let observer = _cluster.primary();
    let mut observer = sqlx::PgConnection::connect_with(&observer).await?;
    let saved: String = sqlx::query_scalar(
        "SELECT documents::text FROM fedis.remote_documents WHERE post_id=$1 AND revision=4",
    )
    .bind(post)
    .fetch_one(&mut observer)
    .await?;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&saved).unwrap(),
        json!([{"url":"https://peer.test/image","icon":"https://peer.test/small"}])
    );
    const PICTURED: &str = "SELECT has_media IS TRUE FROM fedis.posts WHERE id=$1";
    let mut pictured = async || {
        sqlx::query_scalar::<_, bool>(PICTURED)
            .bind(post)
            .fetch_one(&mut observer)
            .await
    };
    assert!(pictured().await?);
    doc["id"] = "https://peer.test/remove-media".into();
    doc["object"]["updated"] = "2026-01-04T00:00:00Z".into();
    doc["object"]["attachment"] = json!([]);
    assert_eq!(apply(store(&doc).await?).await.unwrap(), Applied);
    assert!(!pictured().await?);
    delete["id"] = "https://peer.test/d2".into();
    assert!(!retire(store(&delete).await?).await?);
    delete["actor"] = ACTOR.into();
    delete["object"] = json!({"type":"Tombstone","id":"https://peer.test/n"});
    let removal = store(&delete).await?;
    assert!(retire(removal).await?);
    assert!(!retire(removal).await?);
    let import = async |id| {
        sqlx::query_scalar::<_, Option<i64>>("SELECT fedis.import_note($1)")
            .bind(id)
            .fetch_one(&pool)
            .await
    };
    assert_eq!(import(create).await?, None);
    assert_eq!(apply(tie).await.unwrap(), Ignored);
    delete["id"] = "https://peer.test/d3".into();
    delete["object"] = "https://peer.test/early".into();
    assert!(retire(store(&delete).await?).await?);
    doc["object"]["id"] = delete["object"].clone();
    assert_eq!(apply(store(&doc).await?).await.unwrap(), Ignored);
    doc["type"] = "Create".into();
    doc["id"] = "https://peer.test/late".into();
    assert_eq!(import(store(&doc).await?).await?, None);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT deleted_at IS NOT NULL AND content_html IS NULL
        AND NOT EXISTS (SELECT FROM fedis.remote_documents)
        AND NOT EXISTS (SELECT FROM fedis.post_revisions)
        AND NOT EXISTS (SELECT FROM fedis.post_recipients)
        FROM fedis.posts WHERE id=$1"
        )
        .bind(post)
        .fetch_one(&mut admin)
        .await?
    );
    Ok(())
}

pub(super) async fn owner(admin: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(
        "SELECT fedis.provision_owner('alice@local.test','alice',repeat('x',32)::bytea);
         UPDATE fedis.users SET state='active',handoff_digest=NULL,handoff_expires_at=NULL;
         UPDATE fedis.accounts SET locked=true;
         INSERT INTO fedis.oauth_applications(client_id,secret_digest,name,callbacks,scopes)
         VALUES('app',repeat('a',32)::bytea,'app',ARRAY['https://a.test/end'],ARRAY['read','write']);
         INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,
             grant_generation,callback,scopes)
         SELECT repeat('b',32)::bytea,repeat('c',32)::bytea,m.id,a.id,a.grant_generation,
             a.callbacks[1],a.scopes FROM fedis.account_memberships m JOIN fedis.oauth_applications a ON a.id>0;"
    ).execute(admin).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn quote_responses() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = local_database().await;
    owner(&mut admin).await?;
    let other = "https://peer.test/users/carol";
    for (name, actor) in [("bob", ACTOR), ("carol", other)] {
        sqlx::query(
            "SELECT fedis.cache_actor($1,$2,'peer.test',$1 || '#key','pem',$1 || '/inbox',NULL)",
        )
        .bind(actor)
        .bind(name)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        "INSERT INTO fedis.local_follows(follower, followed, active)
        SELECT a.id,b.id,true FROM fedis.accounts a CROSS JOIN fedis.accounts b
        WHERE a.kind='local' AND b.kind='remote'",
    )
    .execute(&mut admin)
    .await?;
    let mut store = async |sender: &str, doc: &serde_json::Value| {
        sqlx::query_scalar::<_, i64>(
            "INSERT INTO fedis.inbox(sender,key_id,target,body)
             VALUES($1,$1 || '#key','https://local.test/inbox',$2) RETURNING id",
        )
        .bind(sender)
        .bind(doc.to_string().into_bytes())
        .fetch_one(&mut admin)
        .await
    };
    let target = "https://peer.test/n";
    let doc = json!({"type":"Create","actor":ACTOR,"id":"https://peer.test/create",
        "object":{"type":"Note","attributedTo":ACTOR,"id":target,
        "content":"first","published":"2026-01-01T00:00:00Z","to":["https://www.w3.org/ns/activitystreams#Public"]}});
    // An edit can change who may quote a post, even if the text stays.
    let mut n = 0;
    let mut allow = |policy: serde_json::Value| {
        n += 1;
        let mut doc = doc.clone();
        doc["type"] = "Update".into();
        doc["id"] = format!("https://peer.test/update/{n}").into();
        // Mastodon dates only the activity.
        doc["published"] = format!("2026-01-01T00:00:{n:02}Z").into();
        doc["object"]["interactionPolicy"] = json!({"canQuote":policy});
        doc
    };
    let post: i64 = sqlx::query_scalar("SELECT fedis.import_note($1)")
        .bind(store(ACTOR, &doc).await?)
        .fetch_one(&pool)
        .await?;
    let apply = async |work: i64| {
        sqlx::query_scalar::<_, bool>("SELECT fedis.record_quote_response($1)")
            .bind(work)
            .fetch_one(&pool)
            .await
    };
    let publish = async |visibility: &str| {
        sqlx::query_scalar::<_, i64>(
            "SELECT fedis.publish(repeat('b',32)::bytea,NULL,'comment','',false,'en',$2,'{}',NULL,$1)",
        )
        .bind(post)
        .bind(visibility)
        .fetch_one(&pool)
        .await
    };
    let public = "https://www.w3.org/ns/activitystreams#Public";
    let followers = format!("{ACTOR}/followers");
    let following = format!("{ACTOR}/following");
    assert!(publish("public").await.is_err());
    // Alice follows Bob, but not the other way round.
    for (policy, approval) in [
        (
            json!({"automaticApproval":[ACTOR]}),
            json!({"automatic":[],"manual":[],"current_user":"denied"}),
        ),
        (
            json!({"automaticApproval":[],"manualApproval":[public]}),
            json!({"automatic":[],"manual":["public"],"current_user":"manual"}),
        ),
        (
            json!({"automaticApproval":[followers],"manualApproval":"as:Public"}),
            json!({"automatic":["followers"],"manual":["public"],"current_user":"automatic"}),
        ),
        (
            json!({"automaticApproval":following}),
            json!({"automatic":["following"],"manual":[],"current_user":"denied"}),
        ),
        (
            json!({"automaticApproval":[ACTOR,other]}),
            json!({"automatic":["unsupported_policy"],"manual":[],"current_user":"unknown"}),
        ),
        (
            json!({"automaticApproval":public}),
            json!({"automatic":["public"],"manual":[],"current_user":"automatic"}),
        ),
    ] {
        sqlx::query("SELECT * FROM fedis.update_note($1,NULL,NULL)")
            .bind(store(ACTOR, &allow(policy)).await?)
            .execute(&pool)
            .await?;
        let read = async |digest: Option<&[u8]>| -> serde_json::Value {
            let raw: String = sqlx::query_scalar("SELECT payload FROM fedis.status_lookup($1,$2)")
                .bind(post)
                .bind(digest)
                .fetch_one(&pool)
                .await
                .unwrap();
            let status: serde_json::Value = serde_json::from_str(&raw).unwrap();
            assert!(status["edited_at"].is_null());
            status["quote_approval"].clone()
        };
        assert_eq!(read(Some(&[b'b'; 32])).await, approval);
        assert_eq!(read(None).await["current_user"], "denied");
        if approval["current_user"] == "denied" {
            assert!(publish("public").await.is_err());
        }
    }
    assert!(publish("followers").await.is_err());
    // A late change that was made earlier cannot win.
    let mut late = allow(json!({}));
    late["published"] = "2026-01-01T00:00:01Z".into();
    let action: String = sqlx::query_scalar("SELECT action FROM fedis.update_note($1,NULL,NULL)")
        .bind(store(ACTOR, &late).await?)
        .fetch_one(&pool)
        .await?;
    assert_eq!(action, "fetch");
    // Deliver the next activity and return its inbox and body.
    let send = async || {
        let (job, token, item): (i64, i64, i64) =
            sqlx::query_as("SELECT * FROM fedis.claim_deliveries(1)")
                .fetch_one(&pool)
                .await?;
        let sent: (String, String) =
            sqlx::query_as("SELECT inbox,payload FROM fedis.delivery_target($1,$2,$3)")
                .bind(job)
                .bind(token)
                .bind(item)
                .fetch_one(&pool)
                .await?;
        sqlx::query("SELECT fedis.finish_delivery($1,$2,'sent',0)")
            .bind(job)
            .bind(token)
            .execute(&pool)
            .await?;
        Ok::<_, sqlx::Error>(sent)
    };
    for early in [false, true] {
        // A quiet quote reaches the author as well.
        let quote = publish(if early { "unlisted" } else { "public" }).await?;
        let read = async || {
            let raw: String =
                sqlx::query_scalar("SELECT payload FROM fedis.status_lookup($1,NULL)")
                    .bind(quote)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            serde_json::from_str::<serde_json::Value>(&raw).unwrap()
        };
        // The withdrawal of the first quote goes out before the second request.
        let request = loop {
            let (inbox, body) = send().await?;
            assert_eq!(inbox, format!("{ACTOR}/inbox"));
            let body: serde_json::Value = serde_json::from_str(&body).unwrap();
            if body["type"] == "QuoteRequest" {
                break body;
            }
            assert!(early);
        };
        assert_eq!(request["object"], target);
        let uri = read().await["uri"].as_str().unwrap().to_owned();
        let proof = format!("https://peer.test/auth/{quote}");
        let accept = json!({"id":format!("{proof}#accept"),"type":"Accept","actor":ACTOR,"result":proof,
            "object":{"id":format!("{uri}/quote-request"),"type":"QuoteRequest",
                "actor":"https://local.test/users/alice","instrument":uri,"object":target}});
        let delete = json!({"id":format!("{proof}#delete"),"type":"Delete","actor":ACTOR,
            "object":{"id":proof,"type":"QuoteAuthorization","attributedTo":ACTOR,
                "interactingObject":uri,"interactionTarget":target}});
        assert!(!apply(store(other, &accept).await?).await?);
        for path in [
            "/actor",
            "/object/id",
            "/object/object",
            "/object/actor",
            "/object/instrument",
            "/result",
        ] {
            let mut bad = accept.clone();
            *bad.pointer_mut(path).unwrap() = "https://wrong.test/x".into();
            assert!(!apply(store(ACTOR, &bad).await?).await?);
        }
        let mut forged = accept.clone();
        forged["actor"] = other.into();
        assert!(!apply(store(other, &forged).await?).await?);
        assert!(read().await["quote"]["quoted_status"].is_null());
        if early {
            assert!(apply(store(ACTOR, &delete).await?).await?);
        }
        assert!(apply(store(ACTOR, &accept).await?).await?);
        if !early {
            let mut bad = delete.clone();
            bad["object"]["id"] = "https://peer.test/other".into();
            assert!(!apply(store(ACTOR, &bad).await?).await?);
            assert_eq!(read().await["quote"]["quoted_status"]["uri"], target);
            sqlx::query("SELECT fedis.edit_status($1,repeat('b',32)::bytea,'corrected')")
                .bind(quote)
                .execute(&pool)
                .await?;
            assert_eq!(sqlx::query_scalar::<_,bool>(
                "SELECT fedis.expand_create(job_id,generation) FROM fedis.claim_jobs('expand',1)")
                .fetch_optional(&pool).await?,Some(false));
            let (inbox, body) = send().await?;
            assert_eq!(inbox, format!("{ACTOR}/inbox"));
            assert!(body.contains("corrected"));
            assert!(apply(store(ACTOR, &delete).await?).await?);
        }
        assert!(!apply(store(ACTOR, &accept).await?).await?);
        assert_eq!(read().await["quote"]["state"], "revoked");
        assert!(read().await["quote"]["quoted_status"].is_null());
        sqlx::query("SELECT fedis.delete_status($1,repeat('b',32)::bytea)")
            .bind(quote)
            .execute(&pool)
            .await?;
    }
    let retired: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM fedis.deliveries d
        JOIN fedis.deliveries prior ON prior.id=d.previous
        WHERE d.retirement IS NOT NULL AND prior.quote_request IS NOT NULL AND d.inbox=prior.inbox",
    )
    .fetch_one(&mut admin)
    .await?;
    assert_eq!(retired, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn remote_questions() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = local_database().await;
    sqlx::query("SELECT fedis.cache_actor($1,'bob','peer.test','key','pem',$1 || '/inbox',NULL)")
        .bind(ACTOR)
        .execute(&pool)
        .await?;
    let mut store = async |doc: &serde_json::Value| {
        sqlx::query_scalar::<_, i64>(
            "INSERT INTO fedis.inbox(sender,key_id,target,body)
             VALUES($1,'key','https://local.test/inbox',$2) RETURNING id",
        )
        .bind(doc["actor"].as_str().unwrap())
        .bind(doc.to_string().into_bytes())
        .fetch_one(&mut admin)
        .await
    };
    let import = async |work| {
        sqlx::query_scalar::<_, Option<i64>>("SELECT fedis.import_note($1)")
            .bind(work)
            .fetch_one(&pool)
            .await
    };
    let update = async |work| {
        sqlx::query_scalar::<_, String>("SELECT action FROM fedis.update_note($1,NULL,NULL)")
            .bind(work)
            .fetch_optional(&pool)
            .await
    };
    let read = async |post| {
        let body: String = sqlx::query_scalar("SELECT payload FROM fedis.status_lookup($1,NULL)")
            .bind(post)
            .fetch_one(&pool)
            .await?;
        Ok::<serde_json::Value, sqlx::Error>(
            serde_json::from_str::<serde_json::Value>(&body).unwrap()["poll"].clone(),
        )
    };
    let mut doc = json!({"type":"Create","actor":ACTOR,"id":"https://peer.test/create",
        "object":{"type":"Question","attributedTo":ACTOR,"id":"https://peer.test/q",
        "published":"2026-01-01T00:00:00Z","content":"pick","to":["https://www.w3.org/ns/activitystreams#Public"],
        "endTime":"2026-01-04T00:00:00Z","oneOf":[
            {"type":"Note","name":"a","replies":{"totalItems":2}},
            {"type":"Note","name":"b","replies":{"totalItems":0}}]}});
    let mut invalid = doc.clone();
    invalid["object"]["oneOf"][0]["name"] = "b".into();
    assert_eq!(import(store(&invalid).await?).await?, None);
    let create = store(&doc).await?;
    let post = import(create).await?.unwrap();
    let first = read(post).await?;
    assert_eq!(first["expired"], true);
    assert_eq!(first["votes_count"], 2);
    doc["type"] = "Update".into();
    doc["id"] = "https://peer.test/count".into();
    doc["object"]["updated"] = "2026-01-02T00:00:00Z".into();
    doc["object"]["oneOf"][0]["replies"]["totalItems"] = 4.into();
    let mut forged = doc.clone();
    forged["actor"] = "https://peer.test/users/carol".into();
    forged["object"]["attributedTo"] = forged["actor"].clone();
    assert_eq!(update(store(&forged).await?).await?, None);
    assert_eq!(read(post).await?, first);
    let tally = store(&doc).await?;
    assert_eq!(update(tally).await?.as_deref(), Some("applied"));
    assert_eq!(update(tally).await?, None);
    assert_eq!(import(create).await?, Some(post));
    let second = read(post).await?;
    assert_eq!(second["votes_count"], 4);
    assert_eq!(second["id"], first["id"]);
    let mut stale = doc.clone();
    stale["id"] = "https://peer.test/late".into();
    doc["id"] = "https://peer.test/edit".into();
    doc["object"]["updated"] = "2026-01-03T00:00:00Z".into();
    doc["object"]["oneOf"][0]["name"] = "c".into();
    doc["object"]["oneOf"][0]["replies"]["totalItems"] = 0.into();
    assert_eq!(
        update(store(&doc).await?).await?.as_deref(),
        Some("applied")
    );
    assert_eq!(update(store(&stale).await?).await?, None);
    let replacement = read(post).await?;
    assert_ne!(replacement["id"], first["id"]);
    assert_eq!(replacement["votes_count"], 0);
    assert_eq!(replacement["options"][0]["title"], "c");

    // Fill the remaining 62 history slots with real edits. A tally
    // refresh still fits, but an additional content edit does not.
    for version in 3..=65 {
        doc["id"] = format!("https://peer.test/edit/{version}").into();
        doc["object"]["updated"] = format!("2026-01-03T00:00:00.{version:03}Z").into();
        doc["object"]["content"] = format!("pick {version}").into();
        assert_eq!(
            update(store(&doc).await?).await?.as_deref(),
            (version <= 64).then_some("applied")
        );
    }
    doc["id"] = "https://peer.test/final".into();
    doc["object"]["updated"] = "2026-01-03T00:00:01Z".into();
    doc["object"]["content"] = "pick 64".into();
    doc["object"]["oneOf"][0]["replies"]["totalItems"] = 7.into();
    assert_eq!(
        update(store(&doc).await?).await?.as_deref(),
        Some("applied")
    );
    assert_eq!(read(post).await?["votes_count"], 7);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn incoming_ballots() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = local_database().await;
    owner(&mut admin).await?;
    let voter: i64 = sqlx::query_scalar(
        "SELECT fedis.cache_actor($1,'bob','peer.test','key','pem',$1 || '/inbox',NULL)",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await?;
    let post: i64 = sqlx::query_scalar(
        "SELECT fedis.publish(repeat('b',32)::bytea,NULL,'pick','',false,NULL,'followers','{}',
            spec => '{\"options\":[\"red\",\"green\"],\"multiple\":false,\"hide_totals\":false,\"expires_in\":600}')",
    ).fetch_one(&pool).await?;
    let uri: String = sqlx::query_scalar("SELECT object_uri FROM fedis.posts WHERE id=$1")
        .bind(post)
        .fetch_one(&mut admin)
        .await?;
    let alice = "https://local.test/users/alice";
    let vote = |id, name: &str| {
        json!({"type":"Create","actor":ACTOR,"to":alice,
        "id":format!("{ACTOR}#votes/{id}/activity"), "object":{"type":"Note",
        "id":format!("{ACTOR}#votes/{id}"),"attributedTo":ACTOR,"name":name,
        "inReplyTo":uri,"to":alice}})
    };
    let record = async |doc: serde_json::Value, db: &mut sqlx::PgConnection| {
        let work: i64 = sqlx::query_scalar(
            "INSERT INTO fedis.inbox(sender,key_id,target,body)
             VALUES($1,'key','https://local.test/users/alice/inbox',$2) RETURNING id",
        )
        .bind(ACTOR)
        .bind(doc.to_string().into_bytes())
        .fetch_one(db)
        .await?;
        sqlx::query_scalar::<_, bool>("SELECT fedis.record_vote($1)")
            .bind(work)
            .fetch_one(&pool)
            .await
    };
    assert!(!record(vote(1, "red"), &mut admin).await?);
    sqlx::query("INSERT INTO fedis.local_follows(follower,followed,active) SELECT $1,author_id,true FROM fedis.posts")
        .bind(voter).execute(&mut admin).await?;
    let mut forged = vote(2, "green");
    forged["object"]["attributedTo"] = "https://peer.test/users/carol".into();
    assert!(!record(forged, &mut admin).await?);
    let mut public = vote(3, "green");
    public["cc"] = "https://www.w3.org/ns/activitystreams#Public".into();
    assert!(!record(public, &mut admin).await?);
    assert!(record(vote(4, "red"), &mut admin).await?);
    assert!(!record(vote(4, "red"), &mut admin).await?);
    assert!(!record(vote(5, "green"), &mut admin).await?);
    let tally = async |db: &mut sqlx::PgConnection| {
        sqlx::query_as::<_, (i64, i64, Vec<i64>)>("SELECT voters,votes,counts FROM fedis.polls")
            .fetch_one(db)
            .await
    };
    assert_eq!(tally(&mut admin).await?, (1, 1, vec![1, 0]));
    let edit = async |options: &str| {
        sqlx::query("SELECT fedis.edit_status($1,repeat('b',32)::bytea,$2,
            jsonb_build_object('options',$2::jsonb,'multiple',true,'hide_totals',false,'expires_in',600))")
            .bind(post).bind(options).execute(&pool).await
    };
    edit(r#"["red","blue","yellow"]"#).await?;
    assert!(!record(vote(6, "red"), &mut admin).await?);
    assert!(!record(vote(7, "green"), &mut admin).await?);
    assert_eq!(tally(&mut admin).await?, (0, 0, vec![0, 0, 0]));
    assert!(record(vote(8, "blue"), &mut admin).await?);
    assert!(!record(vote(9, "blue"), &mut admin).await?);
    assert!(!record(vote(8, "yellow"), &mut admin).await?);
    assert!(record(vote(10, "yellow"), &mut admin).await?);
    assert_eq!(tally(&mut admin).await?, (1, 2, vec![0, 1, 1]));
    edit(r#"["green","white"]"#).await?;
    assert!(!record(vote(11, "green"), &mut admin).await?);
    sqlx::query("SELECT fedis.edit_status($1,repeat('b',32)::bytea,'change mode',
        '{\"options\":[\"green\",\"white\"],\"multiple\":false,\"hide_totals\":false,\"expires_in\":600}')")
        .bind(post).execute(&pool).await?;
    assert!(!record(vote(12, "white"), &mut admin).await?);
    edit(r#"["green","black"]"#).await?;
    sqlx::query("UPDATE fedis.polls SET expires_at=clock_timestamp()")
        .execute(&mut admin)
        .await?;
    assert!(!record(vote(13, "black"), &mut admin).await?);
    assert_eq!(tally(&mut admin).await?, (0, 0, vec![0, 0]));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn outgoing_ballots() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = local_database().await;
    owner(&mut admin).await?;
    sqlx::query("SELECT fedis.cache_actor($1,'bob','peer.test','key','pem',$1 || '/inbox','https://peer.test/inbox')")
        .bind(ACTOR).execute(&pool).await?;
    let mut doc = json!({"type":"Create","actor":ACTOR,"id":"https://peer.test/create",
        "object":{"type":"Question","attributedTo":ACTOR,"id":"https://peer.test/q",
        "published":"2026-01-01T00:00:00Z","content":"pick","to":["https://www.w3.org/ns/activitystreams#Public"],
        "cc":[format!("{ACTOR}/followers")],
        "endTime":"2099-01-04T00:00:00Z","anyOf":[
            {"type":"Note","name":"a","replies":{"totalItems":2}},
            {"type":"Note","name":"b","replies":{"totalItems":0}}]}});
    let store = async |doc: &serde_json::Value, db: &mut sqlx::PgConnection| {
        sqlx::query_scalar::<_, i64>(
            "INSERT INTO fedis.inbox(sender,key_id,target,body)
             VALUES($1,'key','https://local.test/inbox',$2) RETURNING id",
        )
        .bind(ACTOR)
        .bind(doc.to_string().into_bytes())
        .fetch_one(db)
        .await
    };
    let post: i64 = sqlx::query_scalar("SELECT fedis.import_note($1)")
        .bind(store(&doc, &mut admin).await?)
        .fetch_one(&pool)
        .await?;
    let poll: i64 = sqlx::query_scalar("SELECT id FROM fedis.polls")
        .fetch_one(&mut admin)
        .await?;
    let vote = async || {
        sqlx::query_scalar::<_, Option<i64>>(
            "SELECT fedis.vote(repeat('b',32)::bytea,$1,ARRAY[0,1])",
        )
        .bind(poll)
        .fetch_one(&pool)
        .await
    };
    assert_eq!(vote().await?, Some(post));
    assert_eq!(
        vote()
            .await
            .unwrap_err()
            .as_database_error()
            .unwrap()
            .code()
            .as_deref(),
        Some("22023")
    );
    assert_eq!(
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT votes,(SELECT count(*) FROM fedis.vote_notes) FROM fedis.polls"
        )
        .fetch_one(&mut admin)
        .await?,
        (2, 2)
    );
    let claim = async || {
        sqlx::query_as::<_, (i64, i64, i64)>("SELECT * FROM fedis.claim_deliveries(1)")
            .fetch_one(&pool)
            .await
    };
    let target = async |(job, token, item): (i64, i64, i64)| {
        sqlx::query_as::<_, (String, String)>(
            "SELECT inbox,payload FROM fedis.delivery_target($1,$2,$3)",
        )
        .bind(job)
        .bind(token)
        .bind(item)
        .fetch_optional(&pool)
        .await
    };
    let first = claim().await?;
    let (inbox, body) = target(first).await?.unwrap();
    let note: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(inbox, format!("{ACTOR}/inbox"));
    assert_eq!(note["object"]["name"], "a");
    assert_eq!(note["object"]["to"], ACTOR);
    assert_eq!(note["object"]["inReplyTo"], doc["object"]["id"]);
    assert_eq!(
        note["id"],
        format!("{}/activity", note["object"]["id"].as_str().unwrap())
    );
    // Lose the lease and reclaim the delivery. Keep both identities.
    sqlx::query("UPDATE fedis.jobs SET lease_until=now()-interval '1 second' WHERE id=$1")
        .bind(first.0)
        .execute(&mut admin)
        .await?;
    let retry = claim().await?;
    assert_eq!(first.2, retry.2);
    assert_eq!(target(first).await?, None);
    assert_eq!(target(retry).await?, Some((inbox, body)));
    let first = retry;
    sqlx::query("UPDATE fedis.polls SET expires_at=clock_timestamp()")
        .execute(&mut admin)
        .await?;
    assert_eq!(target(first).await?, None);
    sqlx::query("UPDATE fedis.polls SET expires_at='2099-01-04 00:00:00+00'")
        .execute(&mut admin)
        .await?;
    assert!(target(first).await?.is_some());
    // Untimestamped tallies require a matching origin read and must
    // preserve the timestamp used to order the next real edit.
    doc["type"] = "Update".into();
    doc["to"] = doc["object"]["to"].clone();
    doc["id"] = "https://peer.test/refresh".into();
    let mut conflicting = doc.clone();
    conflicting["cc"] = json!([]);
    assert!(
        sqlx::query_scalar::<_, String>("SELECT action FROM fedis.update_note($1,NULL,NULL)")
            .bind(store(&conflicting, &mut admin).await?)
            .fetch_optional(&pool)
            .await?
            .is_none()
    );
    doc["object"]["anyOf"][1]["replies"]["totalItems"] = 1.into();
    let refresh = store(&doc, &mut admin).await?;
    let generation: i64 = sqlx::query_scalar(
        "SELECT generation FROM fedis.update_note($1,NULL,NULL) WHERE action='fetch'",
    )
    .bind(refresh)
    .fetch_one(&pool)
    .await?;
    let applied: String = sqlx::query_scalar("SELECT action FROM fedis.update_note($1,$2,$3)")
        .bind(refresh)
        .bind(generation)
        .bind(doc["object"].to_string())
        .fetch_one(&pool)
        .await?;
    assert_eq!(applied, "applied");
    assert_eq!(
        sqlx::query_as::<_, (i64, Vec<i32>)>(
            "SELECT votes,choices FROM fedis.polls q JOIN fedis.ballots b ON b.poll_id=q.id"
        )
        .fetch_one(&mut admin)
        .await?,
        (3, vec![0, 1])
    );
    doc["id"] = "https://peer.test/edit".into();
    doc["object"]["updated"] = "2026-01-02T00:00:00Z".into();
    doc["object"]["anyOf"][1]["name"] = "c".into();
    let update: String = sqlx::query_scalar("SELECT action FROM fedis.update_note($1,NULL,NULL)")
        .bind(store(&doc, &mut admin).await?)
        .fetch_one(&pool)
        .await?;
    assert_eq!(update, "applied");
    assert_eq!(target(first).await?, None);
    assert_eq!(vote().await?, None);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.vote_notes")
            .fetch_one(&mut admin)
            .await?,
        0
    );
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
#[ignore = "requires Docker with postgres:19 and cargo build --locked"]
async fn remote_media_cache() -> Result<(), sqlx::Error> {
    use crate::{
        Instance, LocalMail,
        media::{Storage, Store},
        uploads,
    };
    use axum::{Extension, Router, routing::get};
    use std::os::unix::fs::PermissionsExt;
    let _guard = TEST_SIGNER.lock().await;
    let (_cluster, mut admin, pool) = local_database().await;
    owner(&mut admin).await?;
    sqlx::query("SELECT fedis.cache_actor($1,'bob','peer.test','key','pem',$1 || '/inbox',NULL)")
        .bind(ACTOR)
        .execute(&pool)
        .await?;
    sqlx::raw_sql(
        "INSERT INTO fedis.local_follows(follower, followed, active)
        SELECT a.id,b.id,true FROM fedis.accounts a CROSS JOIN fedis.accounts b
        WHERE a.kind='local' AND b.kind='remote';
        UPDATE fedis.user_tokens SET token_digest=sha256(repeat('b',64)::bytea);",
    )
    .execute(&mut admin)
    .await?;
    let mut import = async |name: &str, audience: &str, docs: serde_json::Value| {
        let doc = json!({"type":"Create","actor":ACTOR,"id":format!("https://peer.test/create/{name}"),
            "object":{"type":"Note","attributedTo":ACTOR,"id":format!("https://peer.test/notes/{name}"),
            "published":"2026-01-01T00:00:00Z","content":"hello","to":[audience],"attachment":docs}});
        let work: i64 = sqlx::query_scalar(
            "INSERT INTO fedis.inbox(sender,key_id,target,body)
            VALUES($1,'key','https://local.test/inbox',$2) RETURNING id",
        )
        .bind(ACTOR)
        .bind(doc.to_string().into_bytes())
        .fetch_one(&mut admin)
        .await
        .unwrap();
        sqlx::query_scalar::<_, i64>("SELECT fedis.import_note($1)")
            .bind(work)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let restricted = import("private",&format!("{ACTOR}/followers"),json!([
        {"type":"Document","url":"https://peer.test/picture","name":"caption","mediaType":"video/mp4"},
        {"type":"Document","url":"https://next.test/picture"},
        {"type":"Document","url":"https://peer.test/pause"}
    ])).await;
    let public = import("public","https://www.w3.org/ns/activitystreams#Public",json!([
        {"type":"Document","url":"https://peer.test/picture","icon":{"type":"Image","url":"https://next.test/icon"}},
        {"type":"Document","url":"https://peer.test/removed"},
        {"type":"Document","url":"https://peer.test/final"},
        {"type":"Document","url":"https://peer.test/pause"}
    ])).await;
    let payload: String = sqlx::query_scalar(
        "SELECT payload FROM fedis.status_lookup($1,sha256(repeat('b',64)::bytea))",
    )
    .bind(restricted)
    .fetch_one(&pool)
    .await?;
    let status: serde_json::Value = serde_json::from_str(&payload).unwrap();
    let attachments = &status["media_attachments"];
    assert_eq!(
        attachments[0]["url"],
        format!("https://local.test/media/r{restricted}-1/1/full")
    );
    assert_eq!(attachments[0]["description"], "caption");
    assert_eq!(attachments[0]["type"], "unknown");
    assert!(!attachments.to_string().contains("peer.test"));

    let Fixture { transport, log } = Fixture::start().await;
    domain_admin(&mut admin).await?;
    let domain = "local.test".to_owned();
    let (_, federation) = crate::incoming::build(
        pool.clone(),
        domain.clone(),
        [1; 32].into(),
        true,
        transport,
    );
    let temp = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let store = Arc::new(Store::open(temp.path()).unwrap());
    let original = store.write(Storage::Durable, &b"local"[..], 5).unwrap();
    let app = Router::new()
        .route(
            "/media/{id}/{version}/{variant}",
            get(uploads::files::serve),
        )
        .layer(Extension(federation))
        .layer(Extension(uploads::Service::new(Some(store.clone()))))
        .with_state(Instance {
            shutdown: tokio::sync::watch::channel(()).1,
            live: Default::default(),
            pool: pool.clone(),
            passwords: Default::default(),
            recovery: crate::recovery::Service::new(LocalMail::default().into()),
            totp: crate::totp::Service::new(None),
            passkeys: crate::passkey::Service::new(&domain, LocalMail::default().into()).unwrap(),
            domain,
            registrations: Default::default(),
            sessions: Default::default(),
            uses: Default::default(),
        });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let read = async |id: i64, n: i32, variant: &str, auth: bool| {
        let stream = TcpStream::connect(addr).await.unwrap();
        let (mut client, connection) = http1::handshake(TokioIo::new(stream)).await.unwrap();
        tokio::spawn(connection);
        let mut builder = http::Request::builder()
            .uri(format!("/media/r{id}-{n}/1/{variant}"))
            .header("host", "local.test");
        if auth {
            builder = builder.header("authorization", format!("Bearer {}", "b".repeat(64)));
        }
        let response = client
            .send_request(builder.body(Full::new(Bytes::new())).unwrap())
            .await
            .unwrap();
        let code = response.status().as_u16();
        assert_eq!(
            response.headers()["cache-control"],
            if code == 200 && id != restricted {
                "private, max-age=300"
            } else {
                "private, no-store"
            }
        );
        if code == 200 {
            // The source is an opaque PNG.
            let (mime, magic) = match variant {
                "full" => ("image/png", b"\x89PNG"),
                _ => ("image/jpeg", b"\xff\xd8\xff\xe0"),
            };
            assert_eq!(response.headers()["content-type"], mime);
            let body = response.into_body().collect().await.unwrap().to_bytes();
            assert!(body.starts_with(magic));
        }
        code
    };
    assert_eq!(read(restricted, 1, "full", false).await, 404);
    assert_eq!(read(restricted, 2, "full", true).await, 404);
    assert!(log.requests.lock().unwrap().is_empty());
    assert_eq!(
        tokio::join!(
            read(restricted, 1, "full", true),
            read(restricted, 1, "preview", true)
        ),
        (200, 200)
    );
    assert_eq!(read(restricted, 1, "full", false).await, 404);
    {
        let requests = log.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0].headers()["signature"]
                .to_str()
                .unwrap()
                .contains("/users/alice#main-key")
        );
        assert!(!requests[0].headers().contains_key("authorization"));
    }
    let old: String = sqlx::query_scalar("SELECT full_key FROM fedis.remote_cache")
        .fetch_one(&mut admin)
        .await?;
    assert!(temp.path().join(&old).exists());
    // Simulate eight large, newer entries without allocating real files.
    sqlx::query("INSERT INTO fedis.remote_cache(source,state,expires,bytes,full_key,full_type)
        SELECT sha256(i::text::bytea),'ready',now()+interval '2 days',16777216,'c'||lpad(i::text,64,'0'),'image/png'
        FROM generate_series(1,8) i").execute(&mut admin).await?;
    assert_eq!(read(public, 1, "preview", true).await, 200);
    assert!(!temp.path().join(old).exists());
    assert!(store.read(&original.key, 0, 5).is_ok());
    {
        let requests = log.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].uri(), "/icon");
        assert!(!requests[1].headers().contains_key("signature"));
        assert!(!requests[1].headers().contains_key("authorization"));
    }
    assert_eq!(read(public, 1, "full", false).await, 200);
    assert_eq!(read(public, 2, "full", false).await, 404);
    assert_eq!(read(public, 2, "full", false).await, 404);
    assert_eq!(log.requests.lock().unwrap().len(), 4);
    assert_eq!(read(public, 3, "full", false).await, 404);
    let rule = change_domain(&pool, "peer.test", None, Some(r#"{"severity":"noop"}"#)).await;
    assert_eq!(read(public, 1, "full", false).await, 200);
    change_domain(
        &pool,
        "peer.test",
        Some(rule),
        Some(r#"{"severity":"silence","reject_reports":true}"#),
    )
    .await;
    assert_eq!(read(public, 1, "full", false).await, 200);
    let requests = log.requests.lock().unwrap().len();
    change_domain(
        &pool,
        "peer.test",
        Some(rule),
        Some(r#"{"severity":"suspend"}"#),
    )
    .await;
    assert_eq!(read(public, 1, "full", false).await, 404);
    assert_eq!(log.requests.lock().unwrap().len(), requests);
    change_domain(
        &pool,
        "peer.test",
        Some(rule),
        Some(r#"{"severity":"silence"}"#),
    )
    .await;
    assert_eq!(read(public, 1, "full", false).await, 200);

    let block = async {
        timeout(Duration::from_secs(10), log.stalled.notified())
            .await
            .unwrap();
        let lease: String =
            sqlx::query_scalar("SELECT ticket::text FROM fedis.remote_cache WHERE state='pending'")
                .fetch_one(&mut admin)
                .await
                .unwrap();
        change_domain(
            &pool,
            "peer.test",
            Some(rule),
            Some(r#"{"reject_media":true}"#),
        )
        .await;
        log.resume.notify_one();
        lease
    };
    let (status, lease) = tokio::join!(read(public, 4, "full", false), block);
    assert_eq!(status, 404);
    assert_eq!(read(public, 1, "full", false).await, 404);
    // Even direct stale publication with the original lease must fail.
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT fedis.finish_remote_file($1,1,4,false,NULL,$2,'ready',
        'c'||repeat('0',64),1,'image/png',NULL,0,NULL)"
        )
        .bind(public)
        .bind(lease)
        .fetch_one(&mut admin)
        .await?
    );
    change_domain(
        &pool,
        "peer.test",
        Some(rule),
        Some(r#"{"reject_media":false}"#),
    )
    .await;
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT fedis.permit_origins($1,$1,'report')")
            .bind(ACTOR)
            .fetch_one(&pool)
            .await?
    );
    change_domain(&pool, "peer.test", Some(rule), None).await;
    assert_eq!(read(restricted, 1, "full", true).await, 200);
    let revoke = async {
        timeout(Duration::from_secs(10), log.stalled.notified())
            .await
            .unwrap();
        sqlx::query("UPDATE fedis.local_follows SET active=false")
            .execute(&mut admin)
            .await
            .unwrap();
        log.resume.notify_one();
    };
    assert_eq!(
        tokio::join!(read(restricted, 3, "full", true), revoke).0,
        404
    );
    assert_eq!(read(restricted, 1, "preview", true).await, 404);
    sqlx::query("DELETE FROM fedis.remote_documents WHERE post_id=$1")
        .bind(public)
        .execute(&mut admin)
        .await?;
    assert_eq!(read(public, 1, "full", false).await, 404);
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn incoming_flags() -> Result<(), sqlx::Error> {
    let _guard = TEST_SIGNER.lock().await;
    let (_cluster, mut admin, pool) = local_database().await;
    owner(&mut admin).await?;
    let key = SigningKey::generate_rsa(RsaBits::Rsa2048).unwrap();
    sqlx::query(
        "SELECT fedis.cache_actor($1,'bob','peer.test',$2,$3,'https://peer.test/inbox',null)",
    )
    .bind(ACTOR)
    .bind(KID)
    .bind(key.verifying_key().to_pem())
    .execute(&pool)
    .await?;
    sqlx::raw_sql("INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,source_text,content_html,audience,reply_to_uri)
        SELECT n,a.id,i.actor_uri||'/'||n,'url',now(),now(),'text','html',
            CASE WHEN n=70002 THEN 'direct' ELSE 'public' END,
            CASE WHEN n=70004 THEN 'https://local.test/users/alice/70001' END
        FROM fedis.accounts a JOIN fedis.account_ids i USING(id)
        CROSS JOIN generate_series(70001,70004) n
        WHERE (a.username='alice' AND n<=70002) OR (a.username='bob' AND n>70002)")
        .execute(&mut admin).await?;
    let Fixture { transport, log } = Fixture::start().await;
    let policy = transport.policy.clone();
    let app = crate::incoming::router(
        pool.clone(),
        "local.test".into(),
        [1; 32].into(),
        true,
        transport,
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let post = async |doc: &serde_json::Value| {
        send(
            address,
            signed_body(
                &key,
                KID,
                "/inbox",
                true,
                SystemTime::now(),
                doc.to_string().as_bytes(),
            ),
        )
        .await
    };
    let alice = "https://local.test/users/alice";
    let recipients = (0..129)
        .map(|id| format!("https://local.test/users/u{id}"))
        .collect::<Vec<_>>();
    let mut create = json!({"type":"Create","actor":ACTOR,"id":"https://peer.test/create",
        "object":{"type":"Note","content":"hi","id":"https://peer.test/n","attributedTo":ACTOR,"to":recipients}});
    assert_eq!(post(&create).await, 429);
    create["object"].as_object_mut().unwrap().remove("to");
    create["cc"] = json!(recipients);
    assert_eq!(post(&create).await, 429);
    let mut doc = json!({"type":"Flag","actor":ACTOR,"id":"https://other.test/f","object":alice});
    assert_eq!(post(&doc).await, 400);
    doc["id"] = json!("https://peer.test/flag/1");
    doc["actor"] = json!(alice);
    assert_eq!(post(&doc).await, 400);
    doc["actor"] = json!(ACTOR);
    assert_eq!(post(&doc).await, 202);
    sqlx::query("UPDATE fedis.abuse_counts SET hits=80 WHERE reason='origin_report'")
        .execute(&mut admin)
        .await?;
    assert_eq!(post(&doc).await, 429);
    sqlx::query("UPDATE fedis.abuse_counts SET expires_at=now() WHERE reason='origin_report'")
        .execute(&mut admin)
        .await?;
    // The first envelope is still pending. Fill this host's remaining
    // slots without creating jobs and verify another host can enqueue.
    sqlx::query(
        "INSERT INTO fedis.inbox(sender,key_id,target,body)
        SELECT 'https://peer.test/other','test','test','x' FROM generate_series(1,511)",
    )
    .execute(&mut admin)
    .await?;
    assert_eq!(post(&doc).await, 429);
    sqlx::query(
        "INSERT INTO fedis.inbox(sender,key_id,target,body)
        VALUES('https://quiet.test/a','test','test','x')",
    )
    .execute(&mut admin)
    .await?;
    sqlx::query("DELETE FROM fedis.inbox WHERE key_id='test'")
        .execute(&mut admin)
        .await?;
    policy
        .write()
        .unwrap()
        .set(
            "peer.test",
            Some(Restrictions {
                reject_reports: true,
                ..Default::default()
            }),
        )
        .unwrap();
    assert_eq!(post(&doc).await, 401);

    policy.write().unwrap().set("peer.test", None).unwrap();
    domain_admin(&mut admin).await?;
    let rule = change_domain(
        &pool,
        "peer.test",
        None,
        Some(r#"{"severity":"noop","reject_reports":true}"#),
    )
    .await;
    assert_eq!(post(&doc).await, 401);
    let (stop, shutdown) = tokio::sync::watch::channel(false);
    let worker = tokio::spawn(crate::jobs::run_federation_worker(
        pool.clone(),
        "local.test".into(),
        shutdown,
        Transport::new(policy.clone()),
        [1; 32].into(),
    ));
    let drain = async |db: &mut sqlx::PgConnection| {
        timeout(Duration::from_secs(10), async {
            while sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM fedis.inbox)")
                .fetch_one(&mut *db)
                .await
                .unwrap()
            {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap()
    };
    drain(&mut admin).await;
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM fedis.reports)")
            .fetch_one(&mut admin)
            .await?
    );
    change_domain(&pool, "peer.test", Some(rule), None).await;
    sqlx::query(
        "SELECT fedis.set_staff(user_id,id,ARRAY['instance_admin'],ARRAY['instance'])
        FROM fedis.account_memberships",
    )
    .execute(&mut admin)
    .await?;
    doc["object"] = json!([alice,ACTOR,{"id":format!("{alice}/70001")},format!("{alice}/70002"),format!("{ACTOR}/70003"),"https://unknown.test/x"]);
    doc["content"] = json!("<b>plain text</b>");
    assert_eq!(post(&doc).await, 202);
    assert_eq!(post(&doc).await, 202);
    drain(&mut admin).await;
    doc["object"] = json!([alice, format!("{ACTOR}/70004")]);
    doc["content"] = json!("changed");
    assert_eq!(post(&doc).await, 202);
    doc["id"] = json!("https://peer.test/flag/2");
    doc["object"] = json!([ACTOR, format!("{ACTOR}/70004"), format!("{alice}/70001")]);
    assert_eq!(post(&doc).await, 202);
    doc["id"] = json!("https://peer.test/flag/3");
    doc["object"] = json!("https://unknown.test/x");
    assert_eq!(post(&doc).await, 202);
    drain(&mut admin).await;
    timeout(Duration::from_secs(10), async {
        while sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM fedis.notifications WHERE kind='admin.report'",
        )
        .fetch_one(&mut admin)
        .await
        .unwrap()
            != 2
        {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let (status, inbox): (i32, String) = sqlx::query_as(
        "SELECT * FROM fedis.individual_notifications(
        repeat('b',32)::bytea,'list','{\"limit\":40}')",
    )
    .fetch_one(&pool)
    .await?;
    let inbox: Vec<serde_json::Value> = serde_json::from_str(&inbox).unwrap();
    assert_eq!((status, inbox.len()), (200, 2));
    for alert in inbox {
        assert_eq!(alert["type"], "admin.report");
        assert_eq!(alert["account"]["username"], "peer.test");
        assert_eq!(alert["account"]["url"], "https://peer.test/");
        assert!(alert["account"]["id"].as_str().unwrap().starts_with('-'));
    }
    stop.send(true).unwrap();
    worker.await.unwrap().unwrap();
    let cases:Vec<(String,String,Option<i64>)>=sqlx::query_as("SELECT username,comment,post_id FROM fedis.reports r JOIN fedis.accounts a ON a.id=r.target LEFT JOIN fedis.report_posts e ON e.report_id=r.id ORDER BY username")
        .fetch_all(&mut admin).await?;
    assert_eq!(
        cases,
        [
            ("alice".into(), "<b>plain text</b>".into(), Some(70001)),
            ("bob".into(), "changed".into(), Some(70004))
        ]
    );
    assert!(!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM fedis.accounts WHERE suspended) OR EXISTS(SELECT FROM fedis.deliveries) OR EXISTS(SELECT FROM fedis.jobs WHERE kind='incoming_flag')").fetch_one(&mut admin).await?);
    assert!(log.dials.lock().unwrap().is_empty());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19 and Mastodon v5.0.4"]
async fn profile_updates() -> Result<(), sqlx::Error> {
    use std::process::{Command, Stdio};
    let _guard = TEST_SIGNER.lock().await;
    let (_cluster, mut admin, pool) = local_database().await;
    owner(&mut admin).await?;
    sqlx::raw_sql(
        "SELECT fedis.provision_owner('mod@local.test','mod',repeat('y',32)::bytea);
        UPDATE fedis.users SET state='active',handoff_digest=NULL,handoff_expires_at=NULL;
        UPDATE fedis.oauth_applications SET scopes=scopes||ARRAY['admin:write'];
        SELECT fedis.set_staff(m.user_id,m.id,ARRAY['moderate_account'],ARRAY[target.id::text])
            FROM fedis.account_memberships m JOIN fedis.accounts a ON a.id=m.account_id
            CROSS JOIN fedis.accounts target WHERE a.username='mod' AND target.username='alice';
        INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,
             grant_generation,callback,scopes)
        SELECT repeat('d',32)::bytea,repeat('e',32)::bytea,m.membership_id,a.id,a.grant_generation,
             a.callbacks[1],ARRAY['admin:write'] FROM fedis.staff_profiles m JOIN fedis.oauth_applications a ON a.id>0;
        SELECT fedis.cache_actor('https://peer.test/users/bob','bob','peer.test','key','pem',
            'https://peer.test/users/bob/inbox',NULL);
        INSERT INTO fedis.local_follows(follower,followed,active)
            SELECT r.account_id,a.id,true FROM fedis.remote_actors r CROSS JOIN fedis.accounts a WHERE a.username='alice';"
    ).execute(&mut admin).await?;
    let alice = "https://local.test/users/alice";
    let key = [1; 32];
    let actor = crate::actors::document(&mut admin, alice, &key)
        .await
        .unwrap()
        .unwrap();
    let Fixture { transport, log } = Fixture::start().await;
    let subject: i64 = sqlx::query_scalar("SELECT id FROM fedis.accounts WHERE username='alice'")
        .fetch_one(&mut admin)
        .await?;
    let act = async |command: &str, reversal: Option<i64>| {
        sqlx::query_scalar::<_, i64>(
            "SELECT fedis.account_action(repeat('d',32)::bytea,$3,$1,NULL,'private',$2)",
        )
        .bind(command)
        .bind(reversal)
        .bind(subject)
        .fetch_one(&pool)
        .await
    };
    let expand = async |kind: &str| {
        let job = crate::jobs::claim(&pool, "local.test", kind, 1)
            .await?
            .pop()
            .unwrap();
        assert!(
            job.finish(&pool, "local.test", async |tx| {
                assert_eq!(crate::jobs::process_batch(kind, &job, tx).await?, None);
                Ok(None)
            })
            .await?
        );
        Ok::<(), sqlx::Error>(())
    };
    let deliver = || delivery::deliver_one(&pool, "local.test", &transport, &key);
    sqlx::query(
        "SELECT fedis.publish(repeat('b',32)::bytea,NULL,'queued','',
            false,NULL,'followers','{}')",
    )
    .execute(&pool)
    .await?;
    expand("expand").await?;
    let first = act("suspend", None).await?;
    // The pending ordinary Create has lost its sender.
    assert_eq!(deliver().await?, Some(true));
    assert!(log.requests.lock().unwrap().is_empty());
    assert!(
        Signer::load(&mut admin, alice, &key)
            .await
            .unwrap()
            .is_none()
    );
    expand("actor_update").await?;
    // Cancel a queued change before its first send.
    act("reverse", Some(first)).await?;
    assert_eq!(deliver().await?, Some(true));
    assert!(log.requests.lock().unwrap().is_empty());
    expand("actor_update").await?;
    sqlx::query("INSERT INTO fedis.local_blocks SELECT followed,follower FROM fedis.local_follows")
        .execute(&mut admin)
        .await?;
    assert_eq!(deliver().await?, Some(true));
    assert!(log.requests.lock().unwrap().is_empty());
    sqlx::query("DELETE FROM fedis.local_blocks")
        .execute(&mut admin)
        .await?;

    let second = act("suspend", None).await?;
    expand("actor_update").await?;
    assert_eq!(deliver().await?, Some(true));
    act("reverse", Some(second)).await?;
    expand("actor_update").await?;
    assert_eq!(deliver().await?, Some(true));
    let bodies = {
        let requests = log.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let mut bodies = Vec::new();
        for (request, suspended) in requests.iter().zip([true, false]) {
            assert_eq!(request.uri().path(), "/users/bob/inbox");
            assert!(request.headers().contains_key("signature"));
            let doc: serde_json::Value = serde_json::from_slice(request.body()).unwrap();
            assert_eq!(doc["actor"], alice);
            assert_eq!(doc["type"], "Update");
            assert_eq!(doc["object"]["suspended"], suspended);
            assert_eq!(doc["object"]["publicKey"], actor["publicKey"]);
            assert!(!doc.to_string().contains("private"));
            bodies.push(doc);
        }
        bodies
    };
    drop(_guard);
    let mut peer = Command::new("bash")
        .args(["docs/experiments/mastodon-create.sh", "suspension"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = peer.stdin.take().unwrap();
    for doc in bodies {
        writeln!(input, "{doc}").unwrap();
    }
    drop(input);
    assert!(peer.wait().unwrap().success());
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn preview_instance(pool: sqlx::PgPool, domain: String) -> crate::Instance {
    use crate::{Instance, LocalMail};
    Instance {
        shutdown: tokio::sync::watch::channel(()).1,
        live: Default::default(),
        pool,
        passwords: Default::default(),
        recovery: crate::recovery::Service::new(LocalMail::default().into()),
        totp: crate::totp::Service::new(None),
        passkeys: crate::passkey::Service::new(&domain, LocalMail::default().into()).unwrap(),
        domain,
        registrations: Default::default(),
        sessions: Default::default(),
        uses: Default::default(),
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn remote_link_cards() -> Result<(), sqlx::Error> {
    use crate::statuses;
    use axum::{
        Extension,
        extract::{Path, RawQuery, State},
        http::HeaderMap,
    };
    use serde_json::Value;
    let (_cluster, mut admin, pool) = local_database().await;
    owner(&mut admin).await?;
    sqlx::query("UPDATE fedis.user_tokens SET token_digest=sha256(repeat('b',64)::bytea)")
        .execute(&mut admin)
        .await?;
    let author: i64 = sqlx::query_scalar(
        "SELECT fedis.cache_actor($1,'Bob','peer.test','key','pem',$1 || '/inbox',NULL)",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO fedis.local_follows(follower, followed, active)
        SELECT id,$1,true FROM fedis.accounts WHERE kind='local'",
    )
    .bind(author)
    .execute(&mut admin)
    .await?;
    sqlx::query("INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,content_html,audience)
        SELECT 100000+n,$1,$2||'/statuses/'||n,$2||'/statuses/'||n,now(),now(),
        '<p>Headline<br>https://news.test/'||n||'?at_medium=social&amp;at_campaign=feed</p>','public'
        FROM generate_series(1,40) n")
        .bind(author).bind(ACTOR).execute(&mut admin).await?;
    let Fixture { transport, log } = Fixture::start().await;
    // Mastodon rejects more than 20 IDs per request. A full home page
    // needs both batches, each with its own remote IDs.
    for end in [40, 20] {
        let ids = (end - 19..=end).rev();
        let query = ids
            .clone()
            .map(|n| format!("id%5B%5D={n}"))
            .collect::<Vec<_>>()
            .join("&");
        let rows: Vec<_> = ids.map(|n|json!({
            "id":n.to_string(),"uri":format!("{ACTOR}/statuses/{n}"),
            "account":{"uri":ACTOR,"id":"7654321","username":"Bob","acct":"Bob",
                "url":"https://peer.test/@Bob","note":"<p>About <img src='unsafe'>Bob</p>",
                "created_at":"2020-05-01T00:00:00.000Z","avatar":"https://next.test/picture",
                "display_name":"Bob Smith","followers_count":123,"following_count":45,
                "statuses_count":90,"source":{"note":"private"}},
            "visibility":"public","sensitive":false,"card":{"type":"link","title":format!("Story {n}"),
            "url":format!("https://news.test/{n}?at_medium=social&at_campaign=feed"),
            "image":"https://peer.test/picture","width":640,"height":360}
        })).collect();
        log.documents.lock().unwrap().insert(
            format!("/api/v1/statuses?{query}"),
            ("application/json", json!(rows)),
        );
    }
    let instance = preview_instance(pool.clone(), "local.test".into());
    let (_, service) = crate::incoming::build(
        pool,
        instance.domain.clone(),
        [1; 32].into(),
        true,
        transport,
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {}", "b".repeat(64)).parse().unwrap(),
    );
    let body = async |r: axum::response::Response| -> Value {
        serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap()
    };
    let home = || {
        statuses::personal(
            Extension(service.clone()),
            None,
            State(instance.clone()),
            RawQuery(Some("limit=40".into())),
            headers.clone(),
        )
    };
    let detail = || {
        statuses::show(
            Extension(service.clone()),
            State(instance.clone()),
            Path("100001".into()),
            headers.clone(),
        )
    };
    // Concurrent loads share the requests and return the same cards.
    let (first, second) = tokio::join!(home(), home());
    let posts = body(first.unwrap()).await;
    assert_eq!(body(second.unwrap()).await, posts);
    let posts = posts.as_array().unwrap();
    assert_eq!(posts.len(), 40);
    for (post, n) in posts.iter().zip((1..=40).rev()) {
        assert_eq!(post["account"]["id"], author.to_string());
        assert_eq!(post["account"]["display_name"], "Bob Smith");
        assert_eq!(post["account"]["note"], "<p>About Bob</p>");
        assert_eq!(post["account"]["followers_count"], 123);
        assert_eq!(
            post["account"]["avatar"],
            format!("https://local.test/api/v1/accounts/{author}/images/avatar")
        );
        assert!(post["account"].get("source").is_none());
        assert_eq!(post["card"]["title"], format!("Story {n}"));
        assert_eq!(post["card"]["url"], format!("https://news.test/{n}"));
        assert_eq!(
            post["card"]["image"],
            format!("https://local.test/api/v1/statuses/{}/preview", 100000 + n)
        );
    }
    assert_eq!(
        body(detail().await.unwrap()).await["card"],
        posts[39]["card"]
    );
    assert_eq!(log.requests.lock().unwrap().len(), 2);
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn remote_thread_link_cards_without_images() -> Result<(), sqlx::Error> {
    use crate::statuses;
    use axum::{
        Extension,
        extract::{Path, State},
        http::HeaderMap,
    };
    use serde_json::Value;

    let (_cluster, mut admin, pool) = local_database().await;
    owner(&mut admin).await?;
    sqlx::query("UPDATE fedis.user_tokens SET token_digest=sha256(repeat('b',64)::bytea)")
        .execute(&mut admin)
        .await?;
    let author: i64 = sqlx::query_scalar(
        "SELECT fedis.cache_actor($1,'Bob','peer.test',$2,'pem',$1 || '/inbox',NULL)",
    )
    .bind(ACTOR)
    .bind(KID)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,content_html,audience,reply_to_uri)
         SELECT 100000+n,$1,$2||'/statuses/'||n,$2||'/statuses/'||n,now(),now(),
             '<p><a href=\"https://news.test/story\">Story</a></p>','public',
             CASE WHEN n > 1 THEN $2||'/statuses/'||(n-1) END
         FROM generate_series(1,3) n",
    )
    .bind(author)
    .bind(ACTOR)
    .execute(&mut admin)
    .await?;

    let Fixture { transport, log } = Fixture::start().await;
    let status = |n: u32| {
        json!({
            "id":n.to_string(),"uri":format!("{ACTOR}/statuses/{n}"),
            "account":{"uri":ACTOR},"visibility":"public","sensitive":false,
            "favourites_count":5,
            "card":{"type":"link","url":"https://news.test/story","title":format!("Story {n}"),
                    "description":"Text preview","image":null,"html":"<iframe></iframe>"}
        })
    };
    for (path, body) in [
        ("/api/v1/statuses/2/context", json!({"descendants":[]})),
        (
            "/api/v1/statuses?id%5B%5D=1&id%5B%5D=3",
            json!([status(1), status(3)]),
        ),
        ("/api/v1/statuses?id%5B%5D=2", json!([status(2)])),
    ] {
        log.documents
            .lock()
            .unwrap()
            .insert(path.into(), ("application/json", body));
    }
    let instance = preview_instance(pool.clone(), "local.test".into());
    let (_, service) = crate::incoming::build(
        pool,
        instance.domain.clone(),
        [1; 32].into(),
        true,
        transport,
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {}", "b".repeat(64)).parse().unwrap(),
    );
    let body = async |r: axum::response::Response| -> Value {
        serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap()
    };
    let thread = |headers| {
        statuses::context(
            Extension(service.clone()),
            State(instance.clone()),
            Path("100002".into()),
            headers,
        )
    };
    let detail = |id: &str| {
        statuses::show(
            Extension(service.clone()),
            State(instance.clone()),
            Path(id.into()),
            headers.clone(),
        )
    };

    let guest = body(thread(HeaderMap::new()).await.unwrap()).await;
    assert!(guest["descendants"][0]["card"].is_null());
    assert!(log.requests.lock().unwrap().is_empty());

    let context = body(thread(headers.clone()).await.unwrap()).await;
    let ancestor = &context["ancestors"][0];
    let reply = &context["descendants"][0];
    for (post, title) in [(ancestor, "Story 1"), (reply, "Story 3")] {
        let card = &post["card"];
        assert_eq!(card["title"], title);
        assert_eq!(card["description"], "Text preview");
        assert_eq!(card.get("image"), Some(&Value::Null));
        assert_eq!(card["html"], "");
        assert_eq!(post["favourites_count"], 0);
    }
    let guest = body(thread(HeaderMap::new()).await.unwrap()).await;
    assert_eq!(guest["descendants"][0]["card"], reply["card"]);
    assert_eq!(
        body(detail("100003").await.unwrap()).await["card"],
        reply["card"]
    );
    let opened = body(detail("100002").await.unwrap()).await;
    assert_eq!(opened["card"]["title"], "Story 2");
    assert_eq!(opened["card"].get("image"), Some(&Value::Null));
    assert_eq!(log.requests.lock().unwrap().len(), 3);
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn remote_profile_parts() -> Result<(), sqlx::Error> {
    use crate::statuses;
    use axum::{
        Extension,
        extract::{Path, RawQuery, State},
        http::HeaderMap,
    };
    use serde_json::Value;
    let _guard = TEST_SIGNER.lock().await;
    let (_cluster, mut admin, pool) = local_database().await;
    owner(&mut admin).await?;
    sqlx::query("UPDATE fedis.user_tokens SET token_digest=sha256(repeat('b',64)::bytea)")
        .execute(&mut admin)
        .await?;
    let sam = "https://peer.test/users/sam";
    let mut ids = vec![];
    for (actor, name) in [(ACTOR, "bob"), (sam, "sam")] {
        ids.push(
            sqlx::query_scalar::<_, i64>(
                "SELECT fedis.cache_actor($1,$2,'peer.test',$1 || '#key','pem',$1 || '/inbox',NULL)",
            )
            .bind(actor)
            .bind(name)
            .fetch_one(&pool)
            .await?,
        );
    }
    let bob = ids[0];
    let public = "https://www.w3.org/ns/activitystreams#Public";
    let uri = |actor: &str, n: i64| format!("{actor}/statuses/{n}");
    let note = |actor: &str, n: i64, parent: Option<String>| {
        json!({"id":format!("{actor}/statuses/{n}/activity"),"type":"Create","actor":actor,
            "to":[public],"cc":[],"object":{"type":"Note","attributedTo":actor,"id":uri(actor,n),
            "to":[public],"cc":[],"published":format!("2026-01-{:02}T00:00:00Z",n%28+1),
            "content":"<p>Hello</p>","sensitive":false,"inReplyTo":parent}})
    };
    let mut worker = pool.acquire().await?.detach();
    let store = async |conn: &mut sqlx::PgConnection, doc: &Value| {
        sqlx::query_scalar::<_, i64>(
            "INSERT INTO fedis.inbox(sender,key_id,target,body)
            VALUES($1,'key','https://local.test/inbox',$2) RETURNING id",
        )
        .bind(doc["actor"].as_str().unwrap())
        .bind(doc.to_string().into_bytes())
        .fetch_one(conn)
        .await
    };
    const IMPORT: &str = "SELECT fedis.import_note($1)";
    let posts = async |conn: &mut sqlx::PgConnection| {
        sqlx::query_scalar::<_, String>(
            "SELECT p.object_uri FROM fedis.posts p WHERE author_id=$1 AND deleted_at IS NULL
            AND answers_others IS NOT TRUE ORDER BY object_uri",
        )
        .bind(bob)
        .fetch_all(conn)
        .await
    };
    // A thread arrives backwards, along with a branch below a reply of Sam, a
    // loop, a post that answers itself and a reply below a boost.
    for doc in [
        note(ACTOR, 14, Some(uri(ACTOR, 13))),
        note(ACTOR, 13, Some(uri(ACTOR, 12))),
        note(ACTOR, 12, Some(uri(ACTOR, 11))),
        note(ACTOR, 16, Some(uri(ACTOR, 15))),
        note(ACTOR, 15, Some(uri(sam, 10))),
        note(sam, 10, Some(uri(ACTOR, 11))),
        note(ACTOR, 17, Some(uri(ACTOR, 18))),
        note(ACTOR, 18, Some(uri(ACTOR, 17))),
        note(ACTOR, 19, Some(uri(ACTOR, 19))),
        note(sam, 20, Some(uri(ACTOR, 12))),
    ] {
        let work = store(&mut admin, &doc).await?;
        sqlx::query(IMPORT).bind(work).execute(&mut worker).await?;
    }
    assert!(posts(&mut admin).await?.is_empty());
    let work = store(&mut admin, &note(ACTOR, 11, None)).await?;
    sqlx::query(IMPORT).bind(work).execute(&mut worker).await?;
    assert_eq!(
        posts(&mut admin).await?,
        [11, 12, 13, 14].map(|n| uri(ACTOR, n))
    );
    // Deleting a post keeps the rest of the thread, even for a later reply.
    sqlx::query(
        "UPDATE fedis.posts SET deleted_at=now(),version=version+1,url=NULL,published_at=NULL,
        received_at=NULL,content_html=NULL,spoiler_text=NULL,sensitive=NULL,audience=NULL
        WHERE object_uri=ANY($1)",
    )
    .bind(vec![uri(ACTOR, 11), uri(ACTOR, 13), uri(ACTOR, 15)])
    .execute(&mut admin)
    .await?;
    for doc in [
        note(ACTOR, 21, Some(uri(ACTOR, 13))),
        note(ACTOR, 22, Some(uri(ACTOR, 15))),
    ] {
        let work = store(&mut admin, &doc).await?;
        sqlx::query(IMPORT).bind(work).execute(&mut worker).await?;
    }
    assert_eq!(
        posts(&mut admin).await?,
        [12, 14, 21].map(|n| uri(ACTOR, n))
    );
    // Two workers import both ends of a link at once, in either order.
    for (first, second) in [
        (note(ACTOR, 31, None), note(ACTOR, 32, Some(uri(ACTOR, 31)))),
        (note(ACTOR, 34, Some(uri(ACTOR, 33))), note(ACTOR, 33, None)),
    ] {
        let first = store(&mut admin, &first).await?;
        let second = store(&mut admin, &second).await?;
        let mut open = pool.begin().await?;
        sqlx::query(IMPORT).bind(first).execute(&mut *open).await?;
        let (other, ()) = tokio::join!(
            sqlx::query(IMPORT).bind(second).execute(&mut worker),
            async {
                loop {
                    let waiting: bool = sqlx::query_scalar(
                        "SELECT EXISTS (SELECT FROM pg_stat_activity
                        WHERE usename='fedis_runtime' AND wait_event_type='Lock')",
                    )
                    .fetch_one(&mut admin)
                    .await
                    .unwrap();
                    if waiting {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                open.commit().await.unwrap();
            }
        );
        other?;
    }
    assert_eq!(
        posts(&mut admin).await?,
        [12, 14, 21, 31, 32, 33, 34].map(|n| uri(ACTOR, n))
    );

    // Nor does it matter how much of a thread came before its beginning.
    sqlx::raw_sql(
        "SET session_replication_role=replica;
        INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,content_html,
            audience,reply_to_uri,answers_others)
        SELECT 90000+n,(SELECT id FROM fedis.account_ids WHERE actor_uri=base),base||'/statuses/'||5000+n,
            'x',now(),now(),'<p>x</p>','public',base||'/statuses/'||4999+n,true
        FROM generate_series(1,1500) n, (VALUES ('https://peer.test/users/sam')) v(base);
        SET session_replication_role=DEFAULT",
    )
    .execute(&mut admin)
    .await?;
    let work = store(&mut admin, &note(sam, 5000, None)).await?;
    sqlx::query(IMPORT).bind(work).execute(&mut worker).await?;
    let moved: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM fedis.posts WHERE author_id=$1 AND NOT answers_others",
    )
    .bind(ids[1])
    .fetch_one(&mut admin)
    .await?;
    assert_eq!(moved, 1500);

    // Hide everything so far behind 200 replies. The outbox then adds an older
    // post and a picture, and both parts show them on their first page.
    sqlx::query(
        "INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,content_html,
            audience,reply_to_uri)
        SELECT ((extract(epoch FROM timestamptz '2026-02-01')*1000)::bigint<<16)+n,$1,u,u,
            '2026-02-01',now(),'<p>x</p>','public','https://next.test/' || n
        FROM generate_series(1,200) n CROSS JOIN LATERAL (SELECT $2 || '/statuses/' || 1000+n AS u) x",
    )
    .bind(bob)
    .bind(ACTOR)
    .execute(&mut admin)
    .await?;
    let Fixture { transport, log } = Fixture::start().await;
    let put = |target: &str, doc| {
        log.documents
            .lock()
            .unwrap()
            .insert(target.to_owned(), ("application/activity+json", doc));
    };
    let outbox = format!("{ACTOR}/outbox");
    put(
        "/users/bob",
        json!({"id":ACTOR,"type":"Person","outbox":outbox}),
    );
    let page = |query: &str, items: Vec<Value>, next: Option<&str>| {
        json!({"id":format!("{outbox}?{query}"),"type":"OrderedCollectionPage","partOf":outbox,
            "orderedItems":items,"next":next.map(|n| format!("{outbox}?{n}"))})
    };
    let mut picture = note(ACTOR, 40, None);
    picture["object"]["attachment"] =
        json!([{"type":"Document","url":"https://peer.test/picture","name":"Photo"}]);
    put(
        "/users/bob/outbox?page=true",
        page(
            "page=true",
            (1181..=1200)
                .rev()
                .map(|n| note(ACTOR, n, Some(format!("https://next.test/{}", n - 1000))))
                .collect(),
            Some("max_id=1181&page=true"),
        ),
    );
    put(
        "/users/bob/outbox?max_id=1181&page=true",
        page(
            "max_id=1181&page=true",
            vec![note(ACTOR, 41, None), picture],
            None,
        ),
    );
    let domain = "local.test".to_owned();
    let (_, service) = crate::incoming::build(
        pool.clone(),
        domain.clone(),
        [1; 32].into(),
        true,
        transport,
    );
    let instance = preview_instance(pool.clone(), domain);
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {}", "b".repeat(64)).parse().unwrap(),
    );
    let read = async |query: &str, headers: HeaderMap| -> Vec<String> {
        let response = statuses::account(
            Extension(service.clone()),
            State(instance.clone()),
            Path(bob.to_string()),
            RawQuery(Some(query.to_owned())),
            headers,
        )
        .await
        .unwrap();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let items: Value = serde_json::from_slice(&bytes).unwrap();
        items
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["uri"].as_str().unwrap().to_owned())
            .collect()
    };
    // A visitor asks no peer and sees the earlier posts at once.
    let mut known = read("exclude_replies=true", HeaderMap::new()).await;
    known.sort();
    assert_eq!(known, [12, 14, 21, 31, 32, 33, 34].map(|n| uri(ACTOR, n)));
    assert!(read("only_media=true", HeaderMap::new()).await.is_empty());
    assert_eq!(log.requests.lock().unwrap().len(), 0);
    assert_eq!(
        read("only_media=true", headers.clone()).await,
        [uri(ACTOR, 40)]
    );
    let mut found = read("exclude_replies=true", headers.clone()).await;
    found.sort();
    assert_eq!(
        found,
        [12, 14, 21, 31, 32, 33, 34, 40, 41].map(|n| uri(ACTOR, n))
    );
    assert_eq!(read("", headers).await[0], uri(ACTOR, 1200));
    Ok(())
}

// Bob and Sam post once a minute. Their outboxes answer every cursor, as those
// of Mastodon do.
#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn remote_outbox_replies() -> Result<(), sqlx::Error> {
    use crate::statuses;
    use axum::{
        Extension,
        extract::{Path, RawQuery, State},
        http::HeaderMap,
    };
    use serde_json::Value;
    let _guard = TEST_SIGNER.lock().await;
    let (_cluster, mut admin, pool) = local_database().await;
    owner(&mut admin).await?;
    sqlx::query("UPDATE fedis.user_tokens SET token_digest=sha256(repeat('b',64)::bytea)")
        .execute(&mut admin)
        .await?;
    let sam = "https://peer.test/users/sam";
    let jo = "https://next.test/users/jo";
    let mut people = vec![];
    for (actor, name, host) in [
        (ACTOR, "bob", "peer.test"),
        (sam, "sam", "peer.test"),
        (jo, "jo", "next.test"),
    ] {
        people.push(
            sqlx::query_scalar::<_, i64>(
                "SELECT fedis.cache_actor($1,$2,$3,$1 || '#key','pem',$1 || '/inbox',NULL)",
            )
            .bind(actor)
            .bind(name)
            .bind(host)
            .fetch_one(&pool)
            .await?,
        );
    }
    let [bob, chatty, author] = people[..] else {
        unreachable!()
    };
    // The reader follows Bob and wants to hear of every new post.
    sqlx::query(
        "INSERT INTO fedis.local_follows(follower,followed,active,notify)
        SELECT id,$1,true,true FROM fedis.accounts WHERE kind='local'",
    )
    .bind(bob)
    .execute(&mut admin)
    .await?;
    let alice: String = sqlx::query_scalar(
        "SELECT i.actor_uri FROM fedis.account_ids i JOIN fedis.accounts a USING(id) WHERE a.kind='local'",
    )
    .fetch_one(&mut admin)
    .await?;
    let public = "https://www.w3.org/ns/activitystreams#Public";
    let start = 1_767_225_600_000_i64;
    let number = |n: i64| (start + n * 60_000) << 16;
    let uri = |actor: &str, n: i64| format!("{actor}/statuses/{}", number(n));
    let stamp = |n: i64| {
        chrono::DateTime::from_timestamp_millis(start + n * 60_000)
            .unwrap()
            .to_rfc3339()
    };
    let note = |actor: &str, n: i64, parent: Option<String>, to: Value, cc: Value| {
        json!({"id":format!("{}/activity",uri(actor,n)),"type":"Create","actor":actor,"to":to,"cc":cc,
            "object":{"type":"Note","attributedTo":actor,"id":uri(actor,n),"to":to,"cc":cc,
            "published":stamp(n),"content":"<p>Hello</p>","sensitive":false,"inReplyTo":parent}})
    };
    let open = |actor: &str, n: i64, parent: Option<String>| {
        note(actor, n, parent, json!([public]), json!([]))
    };
    let import = async |admin: &mut sqlx::PgConnection, doc: Value| {
        let work: i64 = sqlx::query_scalar(
            "INSERT INTO fedis.inbox(sender,key_id,target,body)
            VALUES($1,'key','https://local.test/inbox',$2) RETURNING id",
        )
        .bind(doc["actor"].as_str().unwrap())
        .bind(doc.to_string().into_bytes())
        .fetch_one(admin)
        .await?;
        sqlx::query_scalar::<_, Option<i64>>("SELECT fedis.import_note($1)")
            .bind(work)
            .fetch_one(&pool)
            .await
    };
    const DELETE: &str = "UPDATE fedis.posts SET deleted_at=now(),version=version+1,url=NULL,
        published_at=NULL,received_at=NULL,content_html=NULL,spoiler_text=NULL,sensitive=NULL,
        audience=NULL WHERE object_uri=ANY($1)";

    // Known before anybody opens the profile: Jo's posts, one of them deleted, and
    // two replies of Bob, one of them deleted as well.
    for n in (2..=59).step_by(3).chain([100, 101]) {
        import(&mut admin, open(jo, n, None)).await?;
    }
    let root = import(&mut admin, open(jo, -1, None)).await?.unwrap();
    import(&mut admin, open(ACTOR, 4, Some(uri(jo, -1)))).await?;
    import(&mut admin, open(ACTOR, 7, Some(uri(jo, -1)))).await?;
    sqlx::query(DELETE)
        .bind(vec![uri(jo, 101), uri(ACTOR, 7)])
        .execute(&mut admin)
        .await?;

    // Three outbox pages with a post, a reply and a boost in turn.
    let (mut outbox, mut posts, mut replies, mut boosts, mut photos) =
        (vec![], vec![], vec![], vec![], vec![]);
    for n in (0..60).rev() {
        match n % 3 {
            0 => {
                let mut doc = open(ACTOR, n, None);
                if n == 30 {
                    // Quiet public
                    doc = note(ACTOR, n, None, json!([]), json!([public]));
                }
                if n % 4 == 0 {
                    doc["object"]["attachment"] = json!([{"type":"Document","url":"https://peer.test/picture","name":"Photo"}]);
                    photos.push(uri(ACTOR, n));
                }
                posts.push(uri(ACTOR, n));
                outbox.push(doc);
            }
            1 => {
                let parent = match n {
                    // The author goes on with a post of the last page.
                    55 => uri(ACTOR, 3),
                    52 => uri(jo, 101),
                    n if n < 40 => uri(jo, -1),
                    n => format!("https://next.test/unknown/{n}"),
                };
                let doc = open(ACTOR, n, Some(parent.clone()));
                outbox.push(match n {
                    49 => note(
                        ACTOR,
                        n,
                        Some(parent),
                        json!([format!("{ACTOR}/followers")]),
                        json!([]),
                    ),
                    46 => note(ACTOR, n, Some(parent), json!([public]), json!([alice])),
                    43 => {
                        let mut doc = doc;
                        doc["object"]["attributedTo"] = json!(jo);
                        doc
                    }
                    40 => {
                        let mut doc = doc;
                        doc["object"]["bcc"] = json!([alice]);
                        doc
                    }
                    37 => note(ACTOR, n, Some(parent), json!([]), json!([public])),
                    // No address that Fedis can keep
                    34 => open(ACTOR, n, Some("http://next.test/old".into())),
                    31 => {
                        let mut doc = doc;
                        doc["object"]["inReplyTo"] = json!([parent]);
                        doc
                    }
                    _ => doc,
                });
                if ![49, 46, 43, 40, 34, 31, 7].contains(&n) {
                    replies.push(uri(ACTOR, n));
                }
            }
            _ => {
                let id = format!("{}/activity", uri(ACTOR, n));
                outbox.push(
                    json!({"type":"Announce","id":id,"actor":ACTOR,"to":[public],
                    "cc":[format!("{ACTOR}/followers")],"published":stamp(n),"object":uri(jo,n)}),
                );
                boosts.push(id);
            }
        }
    }
    let Fixture { transport, log } = Fixture::start().await;
    let put = |target: String, doc| {
        log.documents
            .lock()
            .unwrap()
            .insert(target, ("application/activity+json", doc));
    };
    let publish = |actor: &str, items: &[Value]| {
        let path = actor.strip_prefix("https://peer.test").unwrap();
        let outbox = format!("{actor}/outbox");
        put(
            path.to_owned(),
            json!({"id":actor,"type":"Person","outbox":outbox}),
        );
        let id = |item: &Value| {
            let raw = item["id"]
                .as_str()
                .unwrap()
                .strip_suffix("/activity")
                .unwrap();
            raw.rsplit('/').next().unwrap().to_owned()
        };
        for at in 0..=items.len() {
            let query = |before: &str| format!("max_id={before}&page=true");
            let own = match at {
                0 => "page=true".to_owned(),
                _ => query(&id(&items[at - 1])),
            };
            let page = &items[at..items.len().min(at + 20)];
            let next = (page.len() == 20).then(|| format!("{outbox}?{}", query(&id(&page[19]))));
            put(
                format!("{path}/outbox?{own}"),
                json!({"id":format!("{outbox}?{own}"),"type":"OrderedCollectionPage",
                    "partOf":outbox,"orderedItems":page,"next":next}),
            );
        }
    };
    publish(ACTOR, &outbox);
    let domain = "local.test".to_owned();
    let (_, service) = crate::incoming::build(
        pool.clone(),
        domain.clone(),
        [1; 32].into(),
        true,
        transport,
    );
    let instance = preview_instance(pool.clone(), domain);
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {}", "b".repeat(64)).parse().unwrap(),
    );
    let body = async |response: axum::response::Response| -> Value {
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
    };
    let uris = |items: &Value| -> Vec<String> {
        let items = items.as_array().unwrap().iter();
        items
            .map(|p| p["uri"].as_str().unwrap().to_owned())
            .collect()
    };
    // One page of a profile and the address of the next one
    let read = async |id: i64, query: &str, headers: &HeaderMap| {
        let response = statuses::account(
            Extension(service.clone()),
            State(instance.clone()),
            Path(id.to_string()),
            RawQuery(Some(query.to_owned())),
            headers.clone(),
        )
        .await
        .map_err(|r| r.status().as_u16())?;
        let next = response.headers().get(header::LINK).map(|link| {
            let link = link.to_str().unwrap();
            let next = link.split_once(">; rel=\"next\"").unwrap().0;
            next.split_once('?').unwrap().1.to_owned()
        });
        Ok::<_, u16>((body(response).await, next))
    };
    let walk = async |id: i64, query: &str| {
        let (mut seen, mut query) = (vec![], query.to_owned());
        for _ in 0..20 {
            let (page, next) = read(id, &query, &headers).await.unwrap();
            seen.extend(uris(&page));
            let Some(next) = next else { return seen };
            query = next;
        }
        panic!("no end: {seen:?}");
    };
    let sorted = |lists: &[&Vec<String>]| {
        let mut all: Vec<_> = lists.iter().flat_map(|l| l.iter().cloned()).collect();
        // The minute is in the ID.
        all.sort_by_key(|uri| {
            let id = uri.strip_suffix("/activity").unwrap_or(uri);
            std::cmp::Reverse(id.rsplit('/').next().unwrap().parse::<i64>().unwrap())
        });
        all
    };
    // Whatever the earlier deliveries queued
    let side_effects = async |admin: &mut sqlx::PgConnection| {
        sqlx::query_as::<_, (i64, i64, i64, i64)>(
            "SELECT (SELECT count(*) FROM fedis.jobs),(SELECT count(*) FROM fedis.live_changes),
                (SELECT count(*) FROM fedis.notifications),(SELECT count(*) FROM fedis.inbox)",
        )
        .fetch_one(admin)
        .await
    };
    let before = side_effects(&mut admin).await?;

    // Nobody but a signed-in reader asks the peer.
    assert_eq!(
        uris(&read(bob, "", &HeaderMap::new()).await.unwrap().0),
        [uri(ACTOR, 4)]
    );
    assert!(log.requests.lock().unwrap().is_empty());
    // The first part imports the replies for the others.
    let thread = vec![uri(ACTOR, 55)];
    let first = walk(bob, "exclude_replies=true").await;
    // The end of the thread came before its beginning, so this walk missed it.
    assert_eq!(first, sorted(&[&posts, &boosts]));
    assert_eq!(walk(bob, "").await, sorted(&[&posts, &replies, &boosts]));
    assert_eq!(
        walk(bob, "exclude_replies=true").await,
        sorted(&[&posts, &boosts, &thread])
    );
    assert_eq!(walk(bob, "only_media=true").await, photos);
    assert_eq!(
        walk(bob, "exclude_reblogs=true").await,
        sorted(&[&posts, &replies])
    );
    // A page backwards has the same order.
    let all = sorted(&[&posts, &replies, &boosts]);
    let (page, _) = read(bob, "min_id=1&limit=40", &headers).await.unwrap();
    assert_eq!(uris(&page), all[all.len() - 40..]);
    // No old reply rings, moves a stream or leaves work behind.
    assert_eq!(side_effects(&mut admin).await?, before);
    let shown = |items: &Value, n: i64| {
        let items = items.as_array().unwrap().iter();
        items
            .clone()
            .find(|p| p["uri"] == uri(ACTOR, n))
            .cloned()
            .unwrap()
    };
    let older = format!("limit=40&max_id={}", number(60));
    let (page, _) = read(bob, &older, &headers).await.unwrap();
    assert_eq!(shown(&page, 37)["visibility"], "unlisted");
    assert_eq!(shown(&page, 37)["in_reply_to_id"], root.to_string());
    assert_eq!(
        shown(&page, 37)["in_reply_to_account_id"],
        author.to_string()
    );
    // Unknown and deleted parents look the same.
    for n in [58, 52] {
        assert!(shown(&page, n)["in_reply_to_id"].is_null());
    }
    let parent: String =
        sqlx::query_scalar("SELECT reply_to_uri FROM fedis.posts WHERE object_uri=$1")
            .bind(uri(ACTOR, 58))
            .fetch_one(&mut admin)
            .await?;
    assert_eq!(parent, "https://next.test/unknown/58");
    // Home and the conversation of the known parent keep their order.
    let mut home = vec![];
    let mut query = "limit=40".to_owned();
    loop {
        let response = statuses::personal(
            Extension(service.clone()),
            None,
            State(instance.clone()),
            RawQuery(Some(query)),
            headers.clone(),
        )
        .await
        .unwrap();
        let page = body(response).await;
        let Some(last) = page.as_array().unwrap().last() else {
            break;
        };
        query = format!("limit=40&max_id={}", last["id"].as_str().unwrap());
        home.extend(uris(&page));
    }
    // Home leaves out replies to people the reader does not follow.
    assert_eq!(home, sorted(&[&posts, &boosts, &thread]));
    let context = statuses::context(
        Extension(service.clone()),
        State(instance.clone()),
        Path(root.to_string()),
        headers.clone(),
    )
    .await
    .unwrap();
    let mut below = uris(&body(context).await["descendants"]);
    below.reverse();
    let known: Vec<_> = (0..40)
        .filter(|n| n % 3 == 1 && ![34, 31, 7].contains(n))
        .rev()
        .map(|n| uri(ACTOR, n))
        .collect();
    assert_eq!(below, known);

    // Somebody else wrote 130 replies since the last post. Each search passes
    // 60 of them and leaves an address for the next one.
    let mut outbox: Vec<_> = (1..=130)
        .rev()
        .map(|n| open(sam, n, Some(format!("https://next.test/unknown/{n}"))))
        .collect();
    let mut photo = open(sam, 0, None);
    photo["object"]["attachment"] =
        json!([{"type":"Document","url":"https://peer.test/picture","name":"Photo"}]);
    outbox.push(photo);
    publish(sam, &outbox);
    let count = || log.requests.lock().unwrap().len();
    for part in ["exclude_replies=true", "only_media=true"] {
        // Neither part knows what the other one found.
        sqlx::raw_sql(
            "SET session_replication_role=replica;
            CREATE TEMP TABLE gone AS SELECT p.id,p.object_uri FROM fedis.posts p
                JOIN fedis.account_ids i ON i.id=p.author_id
                WHERE i.actor_uri='https://peer.test/users/sam';
            DELETE FROM fedis.remote_documents WHERE post_id IN (SELECT id FROM gone);
            DELETE FROM fedis.incoming_notes WHERE uri IN (SELECT object_uri FROM gone);
            DELETE FROM fedis.posts WHERE id IN (SELECT id FROM gone);
            DROP TABLE gone;
            SET session_replication_role=DEFAULT",
        )
        .execute(&mut admin)
        .await?;
        let start = count();
        let (page, next) = read(chatty, part, &headers).await.unwrap();
        assert_eq!(page, json!([]));
        // The person and three pages
        assert_eq!(count(), start + 4);
        let next = next.unwrap();
        assert!(next.contains(part), "{next}");
        // The next reader gets the same answer without another request.
        let again = read(chatty, part, &headers).await.unwrap();
        assert_eq!(again, (json!([]), Some(next.clone())));
        assert_eq!(count(), start + 4);
        // Nobody else learns of a search.
        let visitor = read(chatty, part, &HeaderMap::new()).await.unwrap();
        assert_eq!(visitor.0, json!([]));
        let (page, next) = read(chatty, &next, &headers).await.unwrap();
        assert_eq!(page, json!([]));
        let (page, next) = read(chatty, &next.unwrap(), &headers).await.unwrap();
        assert_eq!(uris(&page), [uri(sam, 0)]);
        let end = read(chatty, &next.unwrap(), &headers).await.unwrap();
        assert_eq!(end, (json!([]), None));
    }
    assert_eq!(walk(chatty, "").await.len(), 131);

    // A peer that stops halfway still leaves an address to go on from.
    let forget = async |admin: &mut sqlx::PgConnection| {
        sqlx::query("DELETE FROM fedis.profile_history")
            .execute(admin)
            .await
    };
    forget(&mut admin).await?;
    let second = format!("/users/sam/outbox?max_id={}&page=true", number(111));
    let lost = log.documents.lock().unwrap().remove(&second);
    assert!(lost.is_some());
    sqlx::query(DELETE)
        .bind(vec![uri(sam, 0)])
        .execute(&mut admin)
        .await?;
    let (page, next) = read(chatty, "exclude_replies=true", &headers)
        .await
        .unwrap();
    assert_eq!(page, json!([]));
    let last: i64 = sqlx::query_scalar("SELECT id FROM fedis.posts WHERE object_uri=$1")
        .bind(uri(sam, 111))
        .fetch_one(&mut admin)
        .await?;
    assert!(next.unwrap().ends_with(&format!("max_id={last}")));
    // Without any answer everything known stays readable.
    forget(&mut admin).await?;
    log.documents.lock().unwrap().clear();
    assert_eq!(walk(chatty, "").await.len(), 130);
    assert_eq!(
        read(chatty, "exclude_replies=true", &headers)
            .await
            .unwrap(),
        (json!([]), None)
    );

    // A blocked or suspended person is gone, and nobody asks the peer.
    forget(&mut admin).await?;
    let start = count();
    sqlx::query(
        "INSERT INTO fedis.local_blocks SELECT id,$1 FROM fedis.accounts WHERE kind='local'",
    )
    .bind(chatty)
    .execute(&mut admin)
    .await?;
    sqlx::query("UPDATE fedis.accounts SET suspended=true WHERE id=$1")
        .bind(bob)
        .execute(&mut admin)
        .await?;
    for id in [bob, chatty] {
        assert_eq!(read(id, "", &headers).await, Err(404));
    }
    assert_eq!(count(), start);
    assert_eq!(side_effects(&mut admin).await?.2, before.2);
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
#[ignore = "requires Docker with postgres:19 and cargo build --locked"]
async fn remote_profile() -> Result<(), sqlx::Error> {
    use crate::{profiles, statuses};
    use axum::{
        Extension,
        extract::{Path, RawQuery, State},
        http::HeaderMap,
    };
    use serde_json::Value;
    let _guard = TEST_SIGNER.lock().await;
    let (_cluster, mut admin, pool) = local_database().await;
    owner(&mut admin).await?;
    sqlx::query("UPDATE fedis.user_tokens SET token_digest=sha256(repeat('b',64)::bytea)")
        .execute(&mut admin)
        .await?;
    let id: i64 = sqlx::query_scalar(
        "SELECT fedis.cache_actor($1,'Bob','peer.test','key','pem',$1 || '/inbox',NULL)",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await?;
    let Fixture { transport, log } = Fixture::start().await;
    let put = |target: &str, media, doc| {
        log.documents
            .lock()
            .unwrap()
            .insert(target.to_owned(), (media, doc));
    };
    let domain = "local.test".to_owned();
    let (_, service) = crate::incoming::build(
        pool.clone(),
        domain.clone(),
        [1; 32].into(),
        true,
        transport,
    );
    let instance = preview_instance(pool.clone(), domain);
    // Without a media store pictures still work, only uncached.
    let uploads = crate::uploads::Service::new(None);
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {}", "b".repeat(64)).parse().unwrap(),
    );
    let show = || {
        profiles::show(
            State(instance.clone()),
            Extension(service.clone()),
            Path(id.to_string()),
            headers.clone(),
        )
    };
    let body = async |r: axum::response::Response| -> Value {
        serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap()
    };
    let lookup = "/api/v1/accounts/lookup?acct=bob";
    let mut doc = json!({"uri":"https://peer.test/users/imposter","id":"123","username":"Bob","acct":"bob",
        "url":"https://peer.test/@bob","display_name":"Bob Smith","note":"<p>About <img src='x'>Bob</p>",
        "avatar":"https://next.test/picture","header":"https://next.test/icon","source":{"note":"private"},
        "created_at":"2020-05-01T00:00:00.000Z","followers_count":123,"following_count":45,"statuses_count":6,
        "fields":[{"name":"R&D <b>","value":"<a href='https://peer.test/r' rel='me'><span>https://</span>peer.test/r</a>",
                   "verified_at":"2020-05-01T00:00:00.000Z"},
                  {"name":"Long","value":"x".repeat(2049)},{"name":" ","value":"y"},{"name":"Plain","value":"a &lt; b"}]});
    // Neither another thread host, a different handle, nor a partial
    // account can take the cache slot for this verified author.
    let seed = async |origin: &str, data: &Value| {
        let actor = url::Url::parse(ACTOR).unwrap();
        profiles::seed(&instance, origin, std::iter::once((actor, data))).await;
    };
    let mut stale = doc.clone();
    stale["uri"] = json!(ACTOR);
    stale["display_name"] = json!("Old copy");
    seed("https://next.test", &stale).await;
    let mut wrong = stale.clone();
    wrong["username"] = json!("alice");
    wrong["acct"] = json!("alice");
    seed("https://peer.test", &wrong).await;
    let mut partial = stale.clone();
    partial["statuses_count"] = json!(null);
    seed("https://peer.test", &partial).await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.remote_profiles")
            .fetch_one(&mut admin)
            .await?,
        0
    );
    put(lookup, "application/json", doc.clone());
    // What this instance knows about a remote person is no total.
    let unknown = body(show().await.unwrap()).await;
    assert_eq!(unknown["avatar"], "");
    assert_eq!(unknown["fields"], json!([]));
    assert!(unknown.get("followers_count").is_none() && unknown.get("statuses_count").is_none());
    doc["uri"] = json!(ACTOR);
    put(lookup, "application/json", doc);
    sqlx::query("UPDATE fedis.remote_profiles SET next_lookup=NULL")
        .execute(&mut admin)
        .await?;
    // A concurrent outbox or status lookup can occupy the same host when
    // the Android client opens a profile. Do not lose the profile lease.
    let busy = Slot::reserve(
        &service.as_ref().unwrap().transport.active,
        "peer.test",
        443,
        SlotKind::Regular,
    )
    .unwrap();
    let (shown, ()) = tokio::join!(show(), async {
        tokio::time::sleep(Duration::from_millis(180)).await;
        drop(busy);
    });
    let profile = body(shown.unwrap()).await;
    seed("https://peer.test", &stale).await;
    assert_eq!(body(show().await.unwrap()).await, profile);
    assert_eq!(profile["display_name"], "Bob Smith", "{profile}");
    assert_eq!(profile["note"], "<p>About Bob</p>");
    assert_eq!(profile["id"], id.to_string());
    assert_eq!(profile["created_at"], "2020-05-01T00:00:00.000Z");
    assert_eq!(profile["followers_count"], 123);
    assert_eq!(
        profile["fields"],
        json!([{"name":"R&amp;D &lt;b&gt;","value":"https://peer.test/r","verified_at":null},
               {"name":"Plain","value":"a &lt; b","verified_at":null}])
    );
    assert!(profile.get("limited").is_none());
    assert!(profile.get("source").is_none());
    assert_eq!(
        profile["avatar"],
        format!("https://local.test/api/v1/accounts/{id}/images/avatar")
    );
    let image = profiles::image(
        State(instance.clone()),
        Extension(service.clone()),
        Extension(uploads.clone()),
        Path((id.to_string(), "avatar".into())),
        HeaderMap::new(),
    )
    .await
    .unwrap();
    assert_eq!(image.headers()[header::CONTENT_TYPE], "image/jpeg");
    let public = "https://www.w3.org/ns/activitystreams#Public";
    let note = |n: i64, to: &str| {
        json!({"id":format!("{ACTOR}/statuses/{n}/activity"),"type":"Create","actor":ACTOR,
        "to":[to],"cc":[format!("{ACTOR}/followers")],"object":{"type":"Note","attributedTo":ACTOR,
        "id":format!("{ACTOR}/statuses/{n}"),"to":[to],"cc":[format!("{ACTOR}/followers")],
        "published":"2026-01-01T00:00:00Z","content":"<p>Hello <img src='bad'>world</p>","sensitive":false}})
    };
    let mut wrong = note(2, public);
    wrong["object"]["attributedTo"] = json!("https://peer.test/users/other");
    let mut foreign = note(3, public);
    foreign["object"]["id"] = json!("https://next.test/untrusted");
    // Public only for the activity
    let mut uneven = note(4, &format!("{ACTOR}/followers"));
    uneven["cc"] = json!([public]);
    let ap = "application/activity+json";
    put(
        "/users/bob",
        ap,
        json!({"id":ACTOR,"type":"Person","outbox":format!("{ACTOR}/outbox")}),
    );
    put(
        "/users/bob/outbox?page=true",
        ap,
        json!({
        "id":format!("{ACTOR}/outbox?page=true"),"type":"OrderedCollectionPage","partOf":format!("{ACTOR}/outbox"),
        "orderedItems":[wrong,foreign,uneven,note(5,"https://peer.test/followers"),note(6,public),note(1,public),note(1,public)]}),
    );
    sqlx::query("INSERT INTO fedis.deleted_notes(author,uri) VALUES($1,$2)")
        .bind(id)
        .bind(format!("{ACTOR}/statuses/6"))
        .execute(&mut admin)
        .await?;
    let timeline = async |query: &str, auth: bool| {
        body(
            statuses::account(
                Extension(service.clone()),
                State(instance.clone()),
                Path(id.to_string()),
                RawQuery(Some(query.to_owned())),
                if auth {
                    headers.clone()
                } else {
                    HeaderMap::new()
                },
            )
            .await
            .unwrap(),
        )
        .await
    };
    assert_eq!(timeline("pinned=true", true).await, json!([]));
    assert_eq!(timeline("exclude_replies=true", false).await, json!([]));
    assert_eq!(timeline("max_id=1", true).await, json!([]));
    assert_eq!(log.requests.lock().unwrap().len(), 3);
    let result = timeline("exclude_replies=true&limit=20", true).await;
    assert_eq!(result.as_array().unwrap().len(), 1, "{result}");
    assert_eq!(result[0]["uri"], format!("{ACTOR}/statuses/1"));
    assert_eq!(result[0]["content"], "<p>Hello world</p>");
    assert_eq!(result[0]["account"]["display_name"], "Bob Smith");
    assert_eq!(timeline("only_media=true", true).await, json!([]));
    assert_eq!(timeline("pinned=true", true).await, json!([]));
    assert_eq!(timeline("", true).await, result);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.posts")
            .fetch_one(&mut admin)
            .await?,
        1
    );
    for sql in [
        "SELECT count(*) FROM fedis.inbox",
        "SELECT count(*) FROM fedis.live_changes",
        "SELECT count(*) FROM fedis.jobs WHERE kind='remote_alert'",
    ] {
        assert_eq!(
            sqlx::query_scalar::<_, i64>(sql)
                .fetch_one(&mut admin)
                .await?,
            0
        );
    }
    {
        let requests = log.requests.lock().unwrap();
        // Each part of a profile has a search of its own.
        assert_eq!(requests.len(), 9);
        assert!(
            requests
                .iter()
                .all(|r| !r.headers().contains_key(header::AUTHORIZATION))
        );
        assert!(
            requests[3..]
                .iter()
                .all(|r| r.headers().contains_key("signature"))
        );
    }
    // Two statuses published in the same whole second still sort by
    // the source millisecond. An unrelated ID cannot move a post in time.
    let base = 1_767_225_600_000_i64;
    for offset in [1, 999, 1_000] {
        let n = (base + offset) << 16;
        let stamp: i64 =
            sqlx::query_scalar("SELECT fedis.profile_millis($1,$2,'2026-02-01'::timestamptz)")
                .bind(format!("{ACTOR}/statuses/{n}/activity"))
                .bind(base)
                .fetch_one(&mut admin)
                .await?;
        assert_eq!(stamp, if offset < 1_000 { base + offset } else { base });
    }
    // The local page cursor must identify the wrapper, not its original.
    sqlx::query("DELETE FROM fedis.profile_history")
        .execute(&mut admin)
        .await?;
    let owner = "https://next.test/users/jo";
    let original = format!("{owner}/statuses/99");
    let announce = |n: i32| {
        json!({
            "type":"Announce","id":format!("{ACTOR}/statuses/{n}/activity"),"actor":ACTOR,
            "to":[public],"cc":[format!("{ACTOR}/followers")],"published":"2026-01-03T00:00:00Z",
            "object":original
        })
    };
    sqlx::query("INSERT INTO fedis.early_reaction_undos(actor,uri) VALUES($1,$2)")
        .bind(id)
        .bind(format!("{ACTOR}/statuses/14/activity"))
        .execute(&mut admin)
        .await?;
    let event = announce(13);
    let mut embedded = announce(15);
    embedded["object"] = json!({"type":"Note","content":"unverified"});
    let mut private = announce(16);
    private["to"] = json!([format!("{ACTOR}/followers")]);
    private["cc"] = json!([public]);
    let mut spoofed = announce(17);
    spoofed["actor"] = json!(owner);
    let mut bad = announce(18);
    bad["object"] = json!("https://next.test/users/jo/statuses/100");
    let page = |query: &str, items: Value| {
        json!({"id":format!("{ACTOR}/outbox?{query}"),
        "type":"OrderedCollectionPage","partOf":format!("{ACTOR}/outbox"),"orderedItems":items})
    };
    put(
        "/users/bob/outbox?page=true",
        ap,
        page(
            "page=true",
            json!([bad, spoofed, private, embedded, announce(14), event, event]),
        ),
    );
    put(
        "/users/jo/statuses/100/activity",
        ap,
        json!({"type":"Create","actor":owner,
        "id":"https://next.test/users/jo/statuses/100/activity","to":[public],"object":{
            "id":"https://next.test/users/jo/statuses/100","type":"Note","to":[public],"attributedTo":ACTOR}}),
    );
    put(
        "/users/jo/statuses/99/activity",
        ap,
        json!({"type":"Create","actor":owner,
        "id":format!("{original}/activity"),"to":[public],"object":{
        "id":original,"type":"Note","to":[public],"attributedTo":owner,"published":"2026-01-02T00:00:00Z",
        "inReplyTo":"https://next.test/users/jo/statuses/98",
        "content":"<p>Independent source</p>","sensitive":false}}),
    );
    put(
        "/users/jo",
        ap,
        json!({"id":owner,"type":"Person","preferredUsername":"Jo","inbox":"https://next.test/inbox",
        "publicKey":{"id":format!("{owner}#key"),"owner":owner,
        "publicKeyPem":String::from_utf8(openssl::rsa::Rsa::generate(2048).unwrap().public_key_to_pem().unwrap()).unwrap()}}),
    );
    put(
        "/.well-known/webfinger?resource=acct%3Ajo%40next.test",
        "application/jrd+json",
        json!({"subject":"acct:jo@next.test","links":[{"rel":"self","type":ap,"href":owner}]}),
    );
    put(
        "/api/v1/accounts/lookup?acct=jo",
        "application/json",
        json!({"uri":owner,"acct":"jo","username":"Jo",
        "url":"https://next.test/@jo","display_name":"Jo Test","created_at":"2020-05-01T00:00:00Z",
        "followers_count":73,"avatar":"https://next.test/picture"}),
    );
    let first = statuses::account(
        Extension(service.clone()),
        State(instance.clone()),
        Path(id.to_string()),
        RawQuery(Some("exclude_replies=true&limit=1".into())),
        headers.clone(),
    )
    .await
    .unwrap();
    let links = first.headers()[header::LINK].to_str().unwrap().to_string();
    let data = body(first).await;
    assert_eq!(data[0]["uri"], event["id"], "{data}");
    assert_eq!(data[0]["reblog"]["uri"], original);
    assert_eq!(data[0]["reblog"]["account"]["display_name"], "Jo Test");
    assert_eq!(data[0]["reblog"]["content"], "<p>Independent source</p>");
    let wrapper = data[0]["id"].as_str().unwrap();
    let after = format!("exclude_replies=true&limit=1&max_id={wrapper}");
    assert!(links.contains(&format!("?{after}>; rel=\"next\"")));
    assert_eq!(timeline("exclude_reblogs=true", true).await, result);
    let mut older = note(12, public);
    older["object"]["published"] = json!("2026-01-02T12:00:00Z");
    put(
        "/users/bob/outbox?max_id=13&page=true",
        ap,
        page("page=true&max_id=13", json!([event, older])),
    );
    let count = || log.requests.lock().unwrap().len();
    let prior = count();
    assert_eq!(timeline(&after, false).await[0]["id"], result[0]["id"]);
    assert_eq!(
        timeline(
            &format!("max_id={}", data[0]["reblog"]["id"].as_str().unwrap()),
            true
        )
        .await,
        result
    );
    assert_eq!(prior, count());
    let second = timeline(&after, true).await;
    assert_eq!(second[0]["uri"], format!("{ACTOR}/statuses/12"));
    assert_eq!(timeline(&after, true).await, second);
    assert_eq!(count(), prior + 2);
    assert_eq!(timeline("", true).await.as_array().unwrap().len(), 3);
    // The cached original is now a quote. A filter that hides it must
    // also hide its wrapper and continue past that outbox page.
    sqlx::query(
        "INSERT INTO fedis.post_quotes(post_id,target_uri,target_id,state)
        SELECT o.id,p.object_uri,p.id,'pending' FROM fedis.posts o CROSS JOIN fedis.posts p
        WHERE o.object_uri=$1 AND p.object_uri=$2",
    )
    .bind(&original)
    .bind(format!("{ACTOR}/statuses/1"))
    .execute(&mut admin)
    .await?;
    let mut quoted = page("page=true", json!([event]));
    quoted["next"] = json!(format!("{ACTOR}/outbox?max_id=13&page=true"));
    put("/users/bob/outbox?page=true", ap, quoted);
    put(
        "/users/bob/outbox?max_id=13&page=true",
        ap,
        page("page=true&max_id=13", json!([note(10, public)])),
    );
    let quotes = timeline("", true).await;
    assert_eq!(quotes[0]["reblog"]["quote"]["state"], "pending");
    let plain = timeline("exclude_quotes=true", true).await;
    assert!(
        plain
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["reblog"].is_null())
    );
    assert!(
        plain
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["uri"] == format!("{ACTOR}/statuses/10"))
    );
    sqlx::query("INSERT INTO fedis.local_blocks SELECT a.id,i.id FROM fedis.accounts a CROSS JOIN fedis.account_ids i WHERE a.kind='local' AND i.actor_uri=$1")
        .bind(owner).execute(&mut admin).await?;
    assert_eq!(timeline("", true).await.as_array().unwrap().len(), 3);
    // A cached boost whose original is now blocked must not stop loading.
    sqlx::query("DELETE FROM fedis.profile_history")
        .execute(&mut admin)
        .await?;
    let mut hidden = page("page=true", json!([event]));
    hidden["next"] = json!(format!("{ACTOR}/outbox?max_id=13&page=true"));
    put("/users/bob/outbox?page=true", ap, hidden);
    put(
        "/users/bob/outbox?max_id=13&page=true",
        ap,
        page("page=true&max_id=13", json!([note(11, public)])),
    );
    let visible = timeline("", true).await;
    assert!(
        visible
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["uri"] == format!("{ACTOR}/statuses/11"))
    );

    // Pre-upgrade delivery truncated .900 to .000 in the local ID. Both
    // kinds of older outbox entry must still fit below that exact max_id.
    let day = base + 3 * 86_400_000;
    let anchor = (day << 16) | 2;
    let cursor = (day + 900) << 16;
    sqlx::query("INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,content_html,audience)
        VALUES($1,$2,$3,$3,'2026-01-04T00:00:00Z',now(),'Legacy','public')")
        .bind(anchor).bind(id).bind(format!("{ACTOR}/statuses/{cursor}")).execute(&mut admin).await?;
    let earlier = (day + 800) << 16;
    let mut entry = note(earlier, public);
    entry["object"]["published"] = json!("2026-01-04T00:00:00Z");
    let mut share = announce(19);
    share["id"] = json!(format!("{ACTOR}/statuses/{}/activity", (day + 700) << 16));
    share["published"] = json!("2026-01-04T00:00:00Z");
    share["object"] = result[0]["uri"].clone();
    put(
        &format!("/users/bob/outbox?max_id={cursor}&page=true"),
        ap,
        page(&format!("page=true&max_id={cursor}"), json!([entry, share])),
    );
    let history = timeline(&format!("max_id={anchor}&limit=2"), true).await;
    assert_eq!(history[0]["uri"], format!("{ACTOR}/statuses/{earlier}"));
    assert_eq!(history[1]["uri"], share["id"]);
    // Even after the regular timeline visited this cursor, the media tab
    // must pass a page of text and an unusable document to reach a photo.
    let text: Vec<_> = (30..40).rev().map(|n| note(n, public)).collect();
    let mut plain = page(&format!("page=true&max_id={cursor}"), json!(text));
    plain["next"] = json!(format!("{ACTOR}/outbox?max_id=30&page=true"));
    put(
        &format!("/users/bob/outbox?max_id={cursor}&page=true"),
        ap,
        plain,
    );
    let mut invalid = note(29, public);
    invalid["object"]["attachment"] = json!([{"type":"Document","url":"not a URL"}]);
    let mut skipped = page("page=true&max_id=30", json!([invalid]));
    skipped["next"] = json!(format!("{ACTOR}/outbox?max_id=29&page=true"));
    put("/users/bob/outbox?max_id=30&page=true", ap, skipped);
    let mut photo = note(28, public);
    photo["object"]["published"] = json!("2025-12-31T12:00:00Z");
    photo["object"]["attachment"] =
        json!([{"type":"Document","url":"https://peer.test/picture","name":"Photo"}]);
    let mut previous = note(27, public);
    previous["object"]["published"] = json!("2025-12-30T12:00:00Z");
    previous["object"]["attachment"] = photo["object"]["attachment"].clone();
    put(
        "/users/bob/outbox?max_id=29&page=true",
        ap,
        page("page=true&max_id=29", json!([photo, previous])),
    );
    let media = format!("max_id={anchor}&only_media=true&limit=1");
    let photos = timeline(&media, true).await;
    assert_eq!(photos.as_array().unwrap().len(), 1);
    assert_eq!(photos[0]["uri"], format!("{ACTOR}/statuses/28"));
    assert_eq!(photos[0]["media_attachments"][0]["description"], "Photo");
    let fetched = count();
    assert_eq!(timeline(&media, true).await, photos);
    assert_eq!(count(), fetched);
    // Only the simulated live delivery can enqueue a change or an alert.
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM fedis.live_changes WHERE post_id IS DISTINCT FROM $1"
        )
        .bind(anchor)
        .fetch_one(&mut admin)
        .await?,
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.jobs WHERE kind='remote_alert' AND work_id IS DISTINCT FROM $1")
            .bind(anchor)
            .fetch_one(&mut admin)
            .await?,
        0
    );
    // A feed can outlive the one-day profile cache. The image endpoint
    // must revalidate the card before fetching any image from that origin.
    sqlx::query(
        "UPDATE fedis.remote_profiles SET next_lookup=NULL, refreshed=now()-interval '2 days',
                 details=jsonb_set(details,'{avatar}',to_jsonb('https://next.test/stale'::text))
                 WHERE subject=$1",
    )
    .bind(id)
    .execute(&mut admin)
    .await?;
    let proxy = async || {
        profiles::image(
            State(instance.clone()),
            Extension(service.clone()),
            Extension(uploads.clone()),
            Path((id.to_string(), "avatar".into())),
            HeaderMap::new(),
        )
        .await
    };
    let before = count();
    let (picture, opened) = tokio::join!(proxy(), show());
    assert_eq!(
        picture.unwrap().headers()[header::CONTENT_TYPE],
        "image/jpeg"
    );
    assert_eq!(body(opened.unwrap()).await, profile);
    assert_eq!(count(), before + 2);
    assert!(
        log.requests
            .lock()
            .unwrap()
            .iter()
            .all(|r| r.uri().path() != "/stale")
    );
    // The local status ID differs from both Mastodon servers' IDs.
    let key = result[0]["id"].as_str().unwrap();
    let root = format!("{ACTOR}/statuses/1");
    sqlx::query(
        "UPDATE fedis.posts SET content_html='<p>https://news.test/story?at_medium=social</p>' WHERE object_uri=$1",
    )
    .bind(&root)
    .execute(&mut admin)
    .await?;
    let batch = "/api/v1/statuses?id%5B%5D=1";
    put(
        batch,
        "application/json",
        json!([
            {"id":"1","visibility":"public","uri":root,"account":{"uri":ACTOR},
             "sensitive":false,"reblogs_count":3,"favourites_count":8,"quotes_count":1,"replies_count":2,
             "card":{"type":"link","title":"Story","url":"https://news.test/story?at_medium=social","image":"https://next.test/picture","html":"unsafe"}},
            {"id":"1","visibility":"public","uri":root,"account":{"uri":owner},"reblogs_count":999}
        ]),
    );
    let detail = || {
        statuses::show(
            Extension(service.clone()),
            State(instance.clone()),
            Path(key.into()),
            headers.clone(),
        )
    };
    // Android opens the thread using the status already returned by the profile.
    let before = count();
    let anonymous = timeline("exclude_reblogs=true", false).await;
    assert!(
        anonymous
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["card"].is_null())
    );
    assert_eq!(count(), before);
    let from_profile = timeline("exclude_reblogs=true", true).await;
    let card = &from_profile
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["uri"] == root)
        .unwrap()["card"];
    assert_eq!(card["title"], "Story");
    let shown = body(detail().await.unwrap()).await;
    assert_eq!(*card, shown["card"]);
    assert_eq!(shown["reblogs_count"], 3, "{shown}");
    assert_eq!(shown["favourites_count"], 8);
    assert_eq!(shown["quotes_count"], 1);
    assert_eq!(shown["replies_count"], 2);
    assert_eq!(
        shown["card"]["image"],
        format!("https://local.test/api/v1/statuses/{key}/preview")
    );
    assert_eq!(shown["card"]["html"], "");
    assert_eq!(shown["content"], "<p>https://news.test/story</p>");
    assert_eq!(shown["card"]["url"], "https://news.test/story");
    let preview = statuses::remote::preview(
        State(instance.clone()),
        Extension(service.clone()),
        Extension(uploads.clone()),
        Path(key.into()),
        HeaderMap::new(),
    )
    .await
    .unwrap();
    assert_eq!(preview.headers()[header::CONTENT_TYPE], "image/jpeg");
    let hits = count();
    assert_eq!(body(detail().await.unwrap()).await, shown);
    assert_eq!(count(), hits);
    sqlx::query(
        "INSERT INTO fedis.account_decisions(account_id,actor_id,action,reason)
                VALUES($1,$1,'sensitive','test')",
    )
    .bind(id)
    .execute(&mut admin)
    .await?;
    assert!(body(detail().await.unwrap()).await["card"].is_null());
    assert!(
        statuses::remote::preview(
            State(instance.clone()),
            Extension(service.clone()),
            Extension(uploads.clone()),
            Path(key.into()),
            HeaderMap::new(),
        )
        .await
        .is_err()
    );
    sqlx::query("DELETE FROM fedis.account_decisions WHERE account_id=$1")
        .bind(id)
        .execute(&mut admin)
        .await?;
    sqlx::query("DELETE FROM fedis.local_blocks")
        .execute(&mut admin)
        .await?;
    let reply = format!("{owner}/statuses/101");
    let wrong = format!("{owner}/statuses/102");
    // A numeric context ID can refer to a GoToSocial Note with a ULID.
    let other = "https://next.test/users/lea";
    let ulid = "01MAH20ES3ZJ5638BA4K8STSA7";
    let branch = format!("{other}/statuses/{ulid}");
    let nested = format!("{owner}/statuses/103");
    let leaf = format!("{owner}/statuses/104");
    let misskey = "https://next.test/notes/a16b8c2ad32f4000";
    let forged = "https://next.test/notes/a16b8c2ad32f4001";
    // The actor and canonical account can live on different domains.
    let finger = |domain: &str, actor: &str| {
        put(
            &format!("/.well-known/webfinger?resource=acct%3Ajo%40{domain}"),
            "application/jrd+json",
            json!({"subject":"acct:jo@peer.test","links":[{"rel":"self","type":ap,"href":actor}]}),
        );
    };
    finger("next.test", owner);
    finger("peer.test", ACTOR);
    let federation = service.as_ref().unwrap();
    let signer = federation
        .load_signer("https://local.test/actor")
        .await
        .unwrap();
    assert_eq!(
        discovery::boost_author(
            &pool,
            &federation.transport,
            "local.test",
            &url::Url::parse(owner).unwrap(),
            &signer,
        )
        .await,
        Err(discovery::Error::Invalid)
    );
    finger("peer.test", owner);
    put(
        "/users/lea",
        ap,
        json!({"id":other,"type":"Person","preferredUsername":"lea","inbox":"https://next.test/inbox",
        "publicKey":{"id":format!("{other}/main-key"),"owner":other,
        "publicKeyPem":String::from_utf8(openssl::rsa::Rsa::generate(2048).unwrap().public_key_to_pem().unwrap()).unwrap()}}),
    );
    put(
        "/.well-known/webfinger?resource=acct%3Alea%40next.test",
        "application/jrd+json",
        json!({"subject":"acct:lea@next.test","links":[{"rel":"self","type":ap,"href":other}]}),
    );
    put(
        &format!("/users/lea/statuses/{ulid}"),
        ap,
        json!({"type":"Note","attributedTo":other,"id":branch,"to":public,
            "published":"2026-01-02T00:00:00Z","inReplyTo":root,"content":"<p>First</p>"}),
    );
    for (uri, author) in [(misskey, owner), (forged, ACTOR)] {
        put(
            url::Url::parse(uri).unwrap().path(),
            ap,
            json!({"type":"Note","attributedTo":author,"id":uri,"to":[public],
                "published":"2026-01-05T00:00:00Z","inReplyTo":root,"content":"<p>Standalone reply</p>"}),
        );
    }
    put(
        "/api/v1/statuses/1/context",
        "application/json",
        json!({"descendants":[
            {"id":"7","uri":branch,"visibility":"public","in_reply_to_id":"1"},
            {"id":"8","uri":nested,"visibility":"unlisted","in_reply_to_id":"7"},
            {"id":"9","uri":leaf,"visibility":"public","in_reply_to_id":"8"},
            {"id":"10","uri":reply,"visibility":"public","in_reply_to_id":"1","content":"unverified"},
            {"id":"11","uri":wrong,"visibility":"public","in_reply_to_id":"1"},
            {"id":"12","uri":format!("{owner}/statuses/105"),"visibility":"unlisted","in_reply_to_id":"7"},
            {"id":"13","uri":misskey,"visibility":"public","in_reply_to_id":"1"},
            {"id":"14","uri":forged,"visibility":"public","in_reply_to_id":"1"}
        ]}),
    );
    for (n, parent, to, cc) in [
        (103, &branch, owner, vec![public]),
        (104, &nested, public, vec![]),
        (105, &branch, owner, vec![]),
    ] {
        let uri = format!("{owner}/statuses/{n}");
        put(
            &format!("/users/jo/statuses/{n}/activity"),
            ap,
            json!({
            "type":"Create","actor":owner,"id":format!("{uri}/activity"),"to":[to],"cc":cc,
            "object":{"type":"Note","attributedTo":owner,"id":uri,"to":[to],"cc":cc,
            "published":"2026-01-04T00:00:00Z","inReplyTo":parent,"content":"<p>Nested</p>"}}),
        );
    }
    for (n, uri, parent) in [(101, &reply, &root), (102, &wrong, &reply)] {
        put(
            &format!("/users/jo/statuses/{n}/activity"),
            ap,
            json!({
            "type":"Create","actor":owner,"id":format!("{uri}/activity"),"to":[public],
            "object":{"type":"Note","attributedTo":owner,"id":uri,"to":[public],
              "published":"2026-01-03T00:00:00Z","sensitive":false,"inReplyTo":parent,
              "content":"<p>Verified reply</p>"}}),
        );
    }
    let thread = || {
        statuses::context(
            Extension(service.clone()),
            State(instance.clone()),
            Path(key.into()),
            headers.clone(),
        )
    };
    let hits = count();
    let context = body(thread().await.unwrap()).await;
    let rows = context["descendants"].as_array().unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| r["uri"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [branch.as_str(), &nested, &leaf, &reply, misskey]
    );
    assert_eq!(rows[0]["in_reply_to_id"], key);
    assert_eq!(rows[1]["in_reply_to_id"], rows[0]["id"]);
    assert_eq!(rows[1]["visibility"], "unlisted");
    assert_eq!(rows[2]["in_reply_to_id"], rows[1]["id"]);
    assert_eq!(rows[3]["content"], "<p>Verified reply</p>");
    assert_eq!(rows[3]["in_reply_to_id"], key);
    assert_eq!(rows[4]["in_reply_to_id"], key);
    assert_eq!(rows[3]["account"]["followers_count"], 73);
    assert_eq!(
        rows[3]["account"]["avatar"],
        format!(
            "https://local.test/api/v1/accounts/{}/images/avatar",
            rows[3]["account"]["id"].as_str().unwrap()
        )
    );
    {
        let requests = log.requests.lock().unwrap();
        for path in [ulid, "a16b8c2ad32f4000"] {
            assert!(requests[hits..].iter().any(|r| {
                r.uri().path().ends_with(path) && r.headers().contains_key("signature")
            }));
        }
        assert_eq!(
            requests[hits..]
                .iter()
                .filter(|r| r.uri().path() == "/users/jo")
                .count(),
            1
        );
        assert!(requests[hits..].iter().any(|r| {
            r.uri().query() == Some("resource=acct%3Ajo%40peer.test")
                && r.headers()["host"] == "peer.test"
        }));
    }
    assert_eq!(body(thread().await.unwrap()).await, context);
    assert!(
        log.requests
            .lock()
            .unwrap()
            .iter()
            .all(|r| !r.headers().contains_key(header::AUTHORIZATION))
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn remote_reply_delivery() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = local_database().await;
    owner(&mut admin).await?;
    let bob: i64 = sqlx::query_scalar(
        "SELECT fedis.cache_actor($1,'bob','peer.test',$2,'pem',$1 || '/inbox','https://peer.test/inbox')",
    ).bind(ACTOR).bind(KID).fetch_one(&pool).await?;
    sqlx::query(
        "INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,source_text,content_html,audience)
         SELECT n,$1,$2||'/statuses/'||n,'url',now(),now(),'text','html',
            CASE n WHEN 70001 THEN 'public' WHEN 70002 THEN 'unlisted' ELSE 'followers' END
         FROM generate_series(70001,70003) n",
    ).bind(bob).bind(ACTOR).execute(&mut admin).await?;
    let publish = async |parent: i64, scope: &str, body: &str| {
        sqlx::query_scalar::<_, i64>(
            "SELECT fedis.publish(repeat('b',32)::bytea,$1,$2,'',false,'en',$3,'{}',$4)",
        )
        .bind(body)
        .bind(body)
        .bind(scope)
        .bind(parent)
        .fetch_one(&pool)
        .await
    };
    let body = "@Bob@peer.test hello";
    let reply = publish(70001, "public", body).await?;
    assert_eq!(publish(70001, "public", body).await?, reply);
    let status: String = sqlx::query_scalar("SELECT payload FROM fedis.status_lookup($1,NULL)")
        .bind(reply)
        .fetch_one(&pool)
        .await?;
    let status: serde_json::Value = serde_json::from_str(&status).unwrap();
    assert_eq!(
        status["mentions"],
        json!([{"id":bob.to_string(),"acct":"bob@peer.test","username":"bob","url":ACTOR}])
    );
    let expand = async || {
        sqlx::query_scalar::<_, bool>(
            "SELECT fedis.expand_create(job_id,generation) FROM fedis.claim_jobs('expand',1)",
        )
        .fetch_optional(&pool)
        .await
    };
    assert_eq!(expand().await?, Some(false));
    let (job, token, item): (i64, i64, i64) =
        sqlx::query_as("SELECT * FROM fedis.claim_deliveries(1)")
            .fetch_one(&pool)
            .await?;
    let target = async || {
        sqlx::query_as::<_, (String, String)>(
            "SELECT inbox,payload FROM fedis.delivery_target($1,$2,$3)",
        )
        .bind(job)
        .bind(token)
        .bind(item)
        .fetch_optional(&pool)
        .await
    };
    let (inbox, raw) = target().await?.unwrap();
    assert_eq!(inbox, format!("{ACTOR}/inbox"));
    let create: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let note = &create["object"];
    assert_eq!(note["inReplyTo"], format!("{ACTOR}/statuses/70001"));
    assert_eq!(
        note["cc"],
        json!(["https://local.test/users/alice/followers", ACTOR])
    );
    assert_eq!(create["cc"], note["cc"]);
    assert_eq!(
        note["tag"],
        json!([{"type":"Mention","href":ACTOR,"name":"@bob@peer.test"}])
    );
    let fetched: String = sqlx::query_scalar("SELECT fedis.read_note($1,$2)")
        .bind(note["id"].as_str().unwrap())
        .bind(ACTOR)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&fetched).unwrap(),
        *note
    );
    // A reply still reaches its parent without inventing a mention.
    let silent = publish(70002, "unlisted", "@bob@peer.test.example hello").await?;
    assert_eq!(expand().await?, Some(false));
    let tagged: bool = sqlx::query_scalar(
        "SELECT r.mentioned OR (c.payload->'object' ? 'tag') OR (c.payload->'cc' ? $2)
         FROM fedis.post_recipients r JOIN fedis.post_events e USING(post_id)
         JOIN fedis.outbound_creates c ON c.event=e.id JOIN fedis.deliveries d ON d.event=e.id
         WHERE r.post_id=$1 AND r.account_id=$3",
    )
    .bind(silent)
    .bind(ACTOR)
    .bind(bob)
    .fetch_one(&mut admin)
    .await?;
    assert!(!tagged);
    publish(70001, "followers", "@bob@peer.test restricted").await?;
    sqlx::query(
        "INSERT INTO fedis.local_follows(follower,followed,active)
         SELECT id,$1,true FROM fedis.accounts WHERE kind='local'",
    )
    .bind(bob)
    .execute(&mut admin)
    .await?;
    publish(70003, "public", "@bob@peer.test protected parent").await?;
    assert_eq!(expand().await?, None);
    sqlx::query("UPDATE fedis.accounts SET suspended=true WHERE id=$1")
        .bind(bob)
        .execute(&mut admin)
        .await?;
    assert_eq!(target().await?, None);
    sqlx::query("UPDATE fedis.accounts SET suspended=false WHERE id=$1")
        .bind(bob)
        .execute(&mut admin)
        .await?;
    // Edits reuse the original route even when the recipient also follows us.
    sqlx::query(
        "INSERT INTO fedis.local_follows(follower,followed,active)
         SELECT $1,id,true FROM fedis.accounts WHERE kind='local'",
    )
    .bind(bob)
    .execute(&mut admin)
    .await?;
    sqlx::query(
        "SELECT fedis.edit_status($1,repeat('b',32)::bytea,'@alice @bob@peer.test revised')",
    )
    .bind(reply)
    .execute(&pool)
    .await?;
    assert_eq!(expand().await?, Some(false));
    let updates: Vec<String> = sqlx::query_scalar(
        "SELECT d.inbox FROM fedis.deliveries d JOIN fedis.outbound_creates c ON c.event=d.event
         WHERE c.payload->>'type'='Update' AND c.payload->'cc' ? $1",
    )
    .bind(ACTOR)
    .fetch_all(&mut admin)
    .await?;
    assert_eq!(updates, [format!("{ACTOR}/inbox")]);
    // Local people are named in our own API only.
    let (names, tags): (Vec<String>, String) = sqlx::query_as(
        "SELECT ARRAY(SELECT m->>'acct' FROM jsonb_array_elements(
                fedis.status_mentions($1,NULL)) m ORDER BY 1),
            (payload->'object'->'tag')::text
         FROM fedis.outbound_creates WHERE payload->>'type'='Update'",
    )
    .bind(reply)
    .fetch_one(&mut admin)
    .await?;
    assert_eq!(names, ["alice", "bob@peer.test"]);
    let tags: serde_json::Value = serde_json::from_str(&tags).unwrap();
    assert_eq!(tags, note["tag"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn federation_inbox_worker() -> Result<(), sqlx::Error> {
    let _guard = TEST_SIGNER.lock().await;
    let (_cluster, mut admin, pool) = local_database().await;
    owner(&mut admin).await?;
    sqlx::query("UPDATE fedis.accounts SET locked=false")
        .execute(&mut admin)
        .await?;
    let alice = "https://local.test/users/alice";
    let post: i64 = sqlx::query_scalar(
        "SELECT fedis.publish(repeat('b',32)::bytea,NULL,'pick','',false,NULL,'public','{}',
            spec => '{\"options\":[\"red\",\"green\"],\"multiple\":false,\"hide_totals\":false,\"expires_in\":600}')",
    ).fetch_one(&pool).await?;
    let uri = format!("{alice}/statuses/{post}");
    let Fixture { transport, log } = Fixture::start().await;
    let key = SigningKey::generate_rsa(RsaBits::Rsa2048).unwrap();
    let put = |path: &str, media, doc| {
        log.documents
            .lock()
            .unwrap()
            .insert(path.into(), (media, doc));
    };
    put(
        "/users/bob",
        "application/activity+json",
        json!({
        "id":ACTOR,"type":"Person","preferredUsername":"bob","inbox":format!("{ACTOR}/inbox"),
        "publicKey":{"id":KID,"owner":ACTOR,"publicKeyPem":key.verifying_key().to_pem()}}),
    );
    put(
        "/.well-known/webfinger?resource=acct%3Abob%40peer.test",
        "application/jrd+json",
        json!({"subject":"acct:bob@peer.test","links":[{"rel":"self","type":"application/activity+json","href":ACTOR}]}),
    );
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
        transport,
        [1; 32].into(),
    ));
    let send = async |doc: serde_json::Value| {
        let request = signed_body(
            &key,
            KID,
            "/inbox",
            false,
            SystemTime::now(),
            doc.to_string().as_bytes(),
        );
        assert_eq!(fetch(address, request).await.0, 202);
    };
    let drain = async |db: &mut sqlx::PgConnection| {
        timeout(Duration::from_secs(12),async {
            while sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM fedis.inbox) OR EXISTS(SELECT FROM fedis.deliveries WHERE outcome='pending')")
                .fetch_one(&mut *db).await.unwrap(){
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await.expect("inbox and deliveries did not drain");
    };
    let follow: serde_json::Value = serde_json::from_slice(BODY).unwrap();
    send(follow.clone()).await;
    drain(&mut admin).await;
    send(follow.clone()).await;
    drain(&mut admin).await;
    {
        let requests = log.requests.lock().unwrap();
        let replies: Vec<_> = requests.iter().filter(|r| r.method() == "POST").collect();
        assert_eq!(replies.len(), 1);
        assert!(replies[0].headers().contains_key("signature"));
        let doc: serde_json::Value = serde_json::from_slice(replies[0].body()).unwrap();
        assert_eq!(doc["type"], "Accept");
        assert_eq!(doc["object"]["id"], follow["id"]);
    }
    let public = "https://www.w3.org/ns/activitystreams#Public";
    let like = json!({"id":"https://peer.test/like","actor":ACTOR,"type":"Like","object":uri});
    let boost = json!({"id":"https://peer.test/boost","actor":ACTOR,"type":"Announce","object":uri,"to":[public]});
    send(like.clone()).await;
    send(boost.clone()).await;
    send(json!({"id":"https://peer.test/vote","type":"Create","actor":ACTOR,"to":alice,
        "object":{"type":"Note","attributedTo":ACTOR,"id":"https://peer.test/choice","name":"red","inReplyTo":uri,"to":alice}})).await;
    drain(&mut admin).await;
    let facts = async |db: &mut sqlx::PgConnection| {
        sqlx::query_as::<_,(i64,i64,i64,i64)>(
        "SELECT (SELECT count(*) FROM fedis.local_follows WHERE active),
                (SELECT count(*) FROM fedis.interactions WHERE kind='favourite'),
                (SELECT count(*) FROM fedis.posts WHERE boost_of_id IS NOT NULL AND deleted_at IS NULL),
                (SELECT count(*) FROM fedis.ballots)").fetch_one(db).await.unwrap()
    };
    assert_eq!(facts(&mut admin).await, (1, 1, 1, 1));
    for (n, obj) in [like["id"].clone(), boost, follow["id"].clone()]
        .into_iter()
        .enumerate()
    {
        send(json!({"id":format!("https://peer.test/undo/{n}"),"type":"Undo","actor":ACTOR,"object":obj})).await;
    }
    drain(&mut admin).await;
    assert_eq!(facts(&mut admin).await, (0, 0, 0, 1));
    // An early URI-only Undo is ambiguous until the original arrives.
    for (n, kind) in ["Follow", "Like"].into_iter().enumerate() {
        let id = format!("https://peer.test/early/{n}");
        send(json!({"id":format!("https://peer.test/early-undo/{n}"),"type":"Undo","actor":ACTOR,"object":id})).await;
        drain(&mut admin).await;
        let object = if kind == "Follow" { alice } else { &uri };
        send(json!({"id":id,"type":kind,"actor":ACTOR,"object":object})).await;
    }
    drain(&mut admin).await;
    assert_eq!(facts(&mut admin).await, (0, 0, 0, 1));
    let mut question = json!({"id":"https://peer.test/q","attributedTo":ACTOR,"type":"Question","content":"first",
        "published":"2026-01-01T00:00:00Z","to":[public],"endTime":"2099-01-01T00:00:00Z",
        "oneOf":[{"type":"Note","name":"red"},{"type":"Note","name":"blue"}]});
    send(json!({"id":"https://peer.test/create","type":"Create","actor":ACTOR,"object":question}))
        .await;
    drain(&mut admin).await;
    question["content"] = json!("second");
    put("/q", "application/activity+json", question.clone());
    send(json!({"id":"https://peer.test/edit","type":"Update","actor":ACTOR,"object":question}))
        .await;
    drain(&mut admin).await;
    assert!(
        log.requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.uri().path() == "/q" && r.headers().contains_key("signature"))
    );
    let stored: (i64, String) = sqlx::query_as(
        "SELECT p.version,p.content_html FROM fedis.posts p JOIN fedis.polls q ON q.post_id=p.id
         WHERE p.object_uri='https://peer.test/q'",
    )
    .fetch_one(&mut admin)
    .await?;
    assert_eq!(stored, (2, "<p>second</p>".into()));
    // A forged forwarding envelope cannot overwrite a known Note.
    question["content"] = json!("third");
    question["updated"] = json!("2026-03-01T00:00:00Z");
    send(json!({"id":"https://peer.test/forged","type":"Update","actor":"https://peer.test/users/carol","object":question})).await;
    drain(&mut admin).await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT version FROM fedis.posts WHERE object_uri='https://peer.test/q'"
        )
        .fetch_one(&mut admin)
        .await?,
        2
    );
    send(json!({"id":"https://peer.test/real","type":"Update","actor":ACTOR,"object":question}))
        .await;
    drain(&mut admin).await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT version FROM fedis.posts WHERE object_uri='https://peer.test/q'"
        )
        .fetch_one(&mut admin)
        .await?,
        3
    );
    // Bob boosts an unknown status from another server. Only a followed
    // actor may trigger an origin fetch. A mismatched response is terminal.
    let carol = "https://next.test/users/carol";
    let carol_key = SigningKey::generate_rsa(RsaBits::Rsa2048).unwrap();
    put(
        "/users/carol",
        "application/activity+json",
        json!({
        "id":carol,"type":"Person","preferredUsername":"carol","inbox":format!("{carol}/inbox"),
        "publicKey":{"id":format!("{carol}#key"),"owner":carol,
            "publicKeyPem":carol_key.verifying_key().to_pem()}}),
    );
    put(
        "/.well-known/webfinger?resource=acct%3Acarol%40next.test",
        "application/jrd+json",
        json!({"subject":"acct:carol@next.test","links":[{"rel":"self","type":"application/activity+json","href":carol}]}),
    );
    put(
        "/api/v1/accounts/lookup?acct=carol",
        "application/json",
        json!({
        "acct":"carol","username":"Carol","uri":carol,"url":"https://next.test/@carol",
        "display_name":"Carol News","avatar_static":"https://next.test/picture",
        "created_at":"2020-05-01T00:00:00.000Z","followers_count":59,"following_count":11,
        "statuses_count":123,"note":"<p>About Carol</p>"}),
    );
    let announce = |n| {
        json!({"id":format!("{ACTOR}/statuses/{n}/activity"),"type":"Announce",
        "actor":ACTOR,"object":format!("{carol}/statuses/{n}"),"to":[public]})
    };
    send(announce(41)).await;
    drain(&mut admin).await;
    assert!(
        !log.requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.uri().path().contains("/statuses/41"))
    );
    sqlx::query("INSERT INTO fedis.local_follows(follower,followed,active) SELECT a.id,b.id,true
        FROM fedis.account_ids a CROSS JOIN fedis.account_ids b WHERE a.actor_uri=$1 AND b.actor_uri=$2")
        .bind(alice).bind(ACTOR).execute(&mut admin).await?;
    for n in [42, 43, 44] {
        let src = format!("{carol}/statuses/{n}");
        let mut create = json!({"id":format!("{src}/activity"),"type":"Create","actor":carol,"to":[public],
            "object":{"id":src,"type":"Note","attributedTo":carol,"to":[public],"content":"verified original"}});
        if n == 42 {
            create["object"]["attributedTo"] = json!(ACTOR);
        }
        if n == 43 {
            create["object"]["to"] = json!([ACTOR]);
        }
        put(
            &format!("/users/carol/statuses/{n}/activity"),
            "application/activity+json",
            create,
        );
        send(announce(n)).await;
    }
    drain(&mut admin).await;
    let originals:Vec<(String,String)>=sqlx::query_as(
        "SELECT o.object_uri,o.content_html FROM fedis.posts b JOIN fedis.posts o ON b.boost_of_id=o.id
         WHERE b.deleted_at IS NULL").fetch_all(&mut admin).await?;
    assert_eq!(
        originals,
        [(
            format!("{carol}/statuses/44"),
            "<p>verified original</p>".into()
        )]
    );
    let embedded: String = sqlx::query_scalar(
        "SELECT s.payload FROM fedis.posts b CROSS JOIN LATERAL fedis.status_lookup(b.id,NULL) s
         WHERE b.boost_of_id IS NOT NULL AND b.deleted_at IS NULL",
    )
    .fetch_one(&mut admin)
    .await?;
    let embedded: serde_json::Value = serde_json::from_str(&embedded).unwrap();
    let author = &embedded["reblog"]["account"];
    assert_eq!(author["display_name"], "Carol News");
    assert_eq!(author["followers_count"], 59);
    assert_eq!(author["following_count"], 11);
    assert_eq!(
        author["avatar"],
        format!(
            "https://local.test/api/v1/accounts/{}/images/avatar",
            author["id"].as_str().unwrap()
        )
    );
    assert_eq!(author["avatar_static"], author["avatar"]);
    assert!(
        log.requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.uri().path() == "/users/carol/statuses/44/activity"
                && r.headers().contains_key("signature"))
    );
    stop.send(true).unwrap();
    worker.await.unwrap().unwrap();
    server.abort();
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn public_copy_delivery() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = local_database().await;
    owner(&mut admin).await?;
    let bob: i64 = sqlx::query_scalar(
        "SELECT fedis.cache_actor($1,'bob','peer.test',$2,'pem',$1 || '/inbox','https://peer.test/inbox')",
    ).bind(ACTOR).bind(KID).fetch_one(&pool).await?;
    let publish = async |scope: &str| {
        sqlx::query_scalar::<_, i64>(
            "SELECT fedis.publish(repeat('b',32)::bytea,NULL,'original','',false,'en',$1,'{}')",
        )
        .bind(scope)
        .fetch_one(&pool)
        .await
    };
    let receive = async |queue: &str, doc: serde_json::Value| {
        sqlx::query("SELECT fedis.accept_inbox($1,$2,'https://local.test/inbox',$3)")
            .bind(ACTOR)
            .bind(KID)
            .bind(doc.to_string().as_bytes())
            .execute(&pool)
            .await?;
        sqlx::query(
            "SELECT * FROM fedis.claim_jobs($1,1) j,
             LATERAL fedis.inbox_step(j.job_id,j.generation,NULL,NULL)",
        )
        .bind(queue)
        .execute(&pool)
        .await
    };
    let react = async |post: i64, kind: &str| {
        receive(
            "incoming_activity",
            json!({"id":format!("{ACTOR}/{kind}/{post}"),"actor":ACTOR,"type":kind,
            "object":format!("https://local.test/users/alice/statuses/{post}"),
            "to":["https://www.w3.org/ns/activitystreams#Public"]}),
        )
        .await
    };
    let expand = async || {
        for _ in 0..10 {
            let more: Option<bool> = sqlx::query_scalar(
                "SELECT fedis.finish_job(job_id,generation,
                    CASE WHEN fedis.expand_create(job_id,generation) THEN 0 END)
                 FROM fedis.claim_jobs('expand',1)",
            )
            .fetch_optional(&pool)
            .await?;
            match more {
                None => return Ok::<_, sqlx::Error>(()),
                Some(done) => assert!(done),
            }
        }
        panic!("expansion did not finish")
    };
    let next = async || {
        sqlx::query_as::<_, (i64, i64, i64)>("SELECT * FROM fedis.claim_deliveries(1)")
            .fetch_optional(&pool)
            .await
    };
    let target = async |(job, token, item): (i64, i64, i64)| {
        sqlx::query_as::<_, (String, String)>(
            "SELECT inbox,payload FROM fedis.delivery_target($1,$2,$3)",
        )
        .bind(job)
        .bind(token)
        .bind(item)
        .fetch_optional(&pool)
        .await
    };
    let post = publish("public").await?;
    react(post, "Like").await?;
    expand().await?;
    assert!(next().await?.is_none());
    sqlx::query("SELECT fedis.edit_status($1,repeat('b',32)::bytea,'revised')")
        .bind(post)
        .execute(&pool)
        .await?;
    expand().await?;
    let edit = next()
        .await?
        .expect("a remote favourite without a follow needs the edit");
    let (inbox, doc) = target(edit).await?.unwrap();
    let doc: serde_json::Value = serde_json::from_str(&doc).unwrap();
    assert_eq!(inbox, "https://peer.test/inbox");
    assert_eq!(doc["type"], "Update");
    assert!(
        doc["object"]["content"]
            .as_str()
            .unwrap()
            .contains("revised")
    );
    assert!(!doc.to_string().contains(ACTOR));
    sqlx::query(
        "INSERT INTO fedis.local_blocks SELECT id,$1 FROM fedis.accounts WHERE kind='local'",
    )
    .bind(bob)
    .execute(&mut admin)
    .await?;
    assert!(target(edit).await?.is_none());

    let finish = async |(job, token, _): (i64, i64, i64)| {
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT fedis.finish_delivery($1,$2,'sent',0)")
                .bind(job)
                .bind(token)
                .fetch_one(&pool)
                .await?
        );
        Ok::<_, sqlx::Error>(())
    };
    sqlx::query("DELETE FROM fedis.local_blocks")
        .execute(&mut admin)
        .await?;
    finish(edit).await?;
    let delete = async |id: i64| {
        sqlx::query("SELECT fedis.delete_status($1,repeat('b',32)::bytea)")
            .bind(id)
            .execute(&pool)
            .await?;
        expand().await
    };
    // Delete without any previous delivery, then with both a prior
    // Update and a Like at the same endpoint. Expect exactly one per post.
    let other = publish("unlisted").await?;
    react(other, "Like").await?;
    for id in [other, post] {
        delete(id).await?;
        let removal = next()
            .await?
            .expect("a remote favourite needs a Delete even without an Update");
        let (inbox, wire) = target(removal).await?.unwrap();
        let doc: serde_json::Value = serde_json::from_str(&wire).unwrap();
        assert_eq!(inbox, "https://peer.test/inbox");
        assert_eq!(doc["type"], "Delete");
        assert_eq!(
            doc["object"],
            json!({"type":"Tombstone","id":format!("https://local.test/users/alice/statuses/{id}")})
        );
        assert!(!wire.contains("original") && !wire.contains("revised"));
        finish(removal).await?;
        assert!(next().await?.is_none());
    }

    for kind in ["Announce", "Reply"] {
        let id = publish("public").await?;
        if kind == "Reply" {
            let doc = json!({"id":"https://peer.test/comment","actor":ACTOR,"type":"Create",
                "object":{"type":"Note","content":"reply","attributedTo":ACTOR,
                    "published":"2026-01-01T00:00:00Z","id":"https://peer.test/note",
                    "to":["https://www.w3.org/ns/activitystreams#Public"],
                    "inReplyTo":format!("https://local.test/users/alice/statuses/{id}")}});
            receive("incoming_note", doc).await?;
        } else {
            react(id, kind).await?;
        }
        sqlx::query("SELECT fedis.edit_status($1,repeat('b',32)::bytea,'also revised')")
            .bind(id)
            .execute(&pool)
            .await?;
        expand().await?;
        let edit = next()
            .await?
            .unwrap_or_else(|| panic!("missing Update after {kind}"));
        assert!(target(edit).await?.unwrap().1.contains("also revised"));
        finish(edit).await?;
        assert!(next().await?.is_none());
    }
    // Hidden results never had a public tally delivery. Deletion erases
    // ballots immediately but still has to reach the remote voter.
    let poll:i64=sqlx::query_scalar(
        "SELECT fedis.publish(repeat('b',32)::bytea,NULL,'pick','',false,NULL,'public','{}',
            spec => '{\"options\":[\"red\",\"green\"],\"multiple\":false,\"hide_totals\":true,\"expires_in\":600}')",
    ).fetch_one(&pool).await?;
    let alice = "https://local.test/users/alice";
    let doc = json!({"id":"https://peer.test/pick","type":"Create","actor":ACTOR,"to":alice,
        "object":{"type":"Note","attributedTo":ACTOR,"id":"https://peer.test/selection",
            "name":"red","inReplyTo":format!("{alice}/statuses/{poll}"),"to":alice}});
    receive("incoming_activity", doc).await?;
    delete(poll).await?;
    let removal = next()
        .await?
        .expect("missing Delete for a public poll voter");
    let wire = target(removal).await?.unwrap().1;
    assert!(wire.contains("Tombstone") && !wire.contains("red"));
    finish(removal).await?;

    // Two pages of contacts share one inbox. Keep the final recipient
    // usable if the first page is suspended between expansion and send.
    let popular = publish("public").await?;
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids SELECT n,'https://many.test/u/'||n FROM generate_series(70001,70065) n;
         INSERT INTO fedis.accounts(id,kind,username) SELECT n,'remote','u'||n FROM generate_series(70001,70065) n;
         INSERT INTO fedis.remote_actors(account_id,key_id,public_pem,inbox,shared_inbox)
            SELECT n,'key','pem','https://many.test/u/'||n||'/inbox','https://many.test/inbox'
            FROM generate_series(70001,70065) n;",
    ).execute(&mut admin).await?;
    sqlx::query(
        "INSERT INTO fedis.interactions(account_id,post_id,kind)
        SELECT n,$1,'favourite' FROM generate_series(70001,70065) n",
    )
    .bind(popular)
    .execute(&mut admin)
    .await?;
    delete(popular).await?;
    sqlx::query("UPDATE fedis.accounts SET suspended=true WHERE id BETWEEN 70001 AND 70064")
        .execute(&mut admin)
        .await?;
    let removal = next().await?.unwrap();
    assert_eq!(target(removal).await?.unwrap().0, "https://many.test/inbox");
    sqlx::query("UPDATE fedis.accounts SET suspended=true WHERE id=70065")
        .execute(&mut admin)
        .await?;
    assert!(target(removal).await?.is_none());
    finish(removal).await?;
    assert!(next().await?.is_none());

    // A follower joining late may legitimately like a protected post.
    // The Like cannot extend the original distribution snapshot.
    let limited = publish("followers").await?;
    sqlx::query("INSERT INTO fedis.local_follows(follower,followed,active) SELECT $1,id,true FROM fedis.accounts WHERE kind='local'")
        .bind(bob).execute(&mut admin).await?;
    react(limited, "Like").await?;
    sqlx::query("SELECT fedis.edit_status($1,repeat('b',32)::bytea,'private')")
        .bind(limited)
        .execute(&pool)
        .await?;
    expand().await?;
    assert!(next().await?.is_none());
    delete(limited).await?;
    assert!(next().await?.is_none());
    Ok(())
}

mod addresses;
mod distribution;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod images;
mod private_mentions;
mod remote_mentions;
