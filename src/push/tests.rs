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
    let sealed = service.seal(&[1; 32], device.clone()).await.unwrap();
    assert!(!String::from_utf8_lossy(&sealed).contains("device-secret"));
    assert_eq!(service.response(&[2; 32], 1, &sealed, "{}"), Err(BUSY));
    let response = service.response(&[1; 32], 1, &sealed, "{}").unwrap();
    assert_eq!(response["endpoint"], device["endpoint"]);
    assert!(response.get("keys").is_none());
    assert_eq!(preferences(&json!({"data":{"policy":"bad"}})), Err(BAD));
    assert_eq!(
        preferences(&json!({"data":{"alerts":{"mention":"false"}}})),
        Err(BAD)
    );
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn grant_and_revision() -> Result<(), sqlx::Error> {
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
        INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
        SELECT sha256(convert_to(lpad(i::text,64,'0'),'UTF8')),sha256(convert_to(i::text,'UTF8')),m.id,a.id,
        a.grant_generation,'https://app.test',ARRAY[CASE WHEN i=3 THEN 'read' ELSE 'push' END]
        FROM fedis.account_memberships m CROSS JOIN fedis.oauth_applications a CROSS JOIN generate_series(1,3) i WHERE m.role='editor';")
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
    };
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
fn nested_form() {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        "application/x-www-form-urlencoded".parse().unwrap(),
    );
    let body = input(
        &headers,
        b"subscription[standard]=1&data[alerts][mention]=false&data[policy]=followed",
    )
    .unwrap();
    assert_eq!(body["subscription"]["standard"], true);
    assert_eq!(
        preferences(&body).unwrap(),
        json!({"alerts":{"mention":false},"policy":"followed"})
    );
}
