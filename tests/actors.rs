#![cfg(unix)]
#[allow(dead_code)]
mod support;

use fedis::{
    actors::document,
    database::{accounts::provision, connect, migrate},
};
use openssl::pkey::PKey;
use support::Cluster;

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn durable_actor_keys() {
    let cluster = Cluster::start(19);
    let mut admin = connect(&cluster.primary()).await.unwrap();
    sqlx::raw_sql(
        "CREATE ROLE fedis_migrator LOGIN;
         CREATE ROLE fedis_runtime LOGIN;
         CREATE ROLE fedis_operator NOLOGIN;
         CREATE ROLE tester LOGIN IN ROLE fedis_operator;
         CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    migrate(&cluster.primary().username("fedis_migrator"), "one.test")
        .await
        .unwrap();
    let mut op = connect(&cluster.primary().username("tester"))
        .await
        .unwrap();
    let mut runtime = connect(&cluster.primary().username("fedis_runtime"))
        .await
        .unwrap();

    let user = "https://one.test/users/alex";
    let instance = "https://one.test/actor";
    let key = [42; 32];
    provision(&mut op, "alex@one.test", "alex").await.unwrap();
    for missing in [
        user,
        "https://else.test/actor",
        "https://one.test/users/missing",
    ] {
        assert!(
            document(&mut runtime, missing, &key)
                .await
                .unwrap()
                .is_none()
        );
    }
    sqlx::query(
        "UPDATE fedis.users SET state='active', handoff_digest=NULL, handoff_expires_at=NULL",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    let options = cluster.primary().username("fedis_runtime");
    let mut other = connect(&options).await.unwrap();
    let (a, b) = tokio::join!(
        document(&mut runtime, user, &key),
        document(&mut other, user, &key)
    );
    let person = a.unwrap().unwrap();
    assert_eq!(person, b.unwrap().unwrap());
    let app = document(&mut runtime, instance, &key)
        .await
        .unwrap()
        .unwrap();
    for (actor, uri, kind, handle) in [
        (&person, user, "Person", "alex"),
        (&app, instance, "Application", "one.test"),
    ] {
        assert_eq!(actor["id"], uri);
        assert_eq!(actor["type"], kind);
        assert_eq!(actor["preferredUsername"], handle);
        assert_eq!(actor["publicKey"]["owner"], uri);
        assert_eq!(actor["publicKey"]["id"], format!("{uri}#main-key"));
        assert_eq!(actor["inbox"], format!("{uri}/inbox"));
        assert_eq!(actor["followers"], format!("{uri}/followers"));
        assert_eq!(actor["endpoints"]["sharedInbox"], "https://one.test/inbox");
        let pem = actor["publicKey"]["publicKeyPem"]
            .as_str()
            .unwrap()
            .as_bytes();
        assert_eq!(
            PKey::public_key_from_pem(pem)
                .unwrap()
                .rsa()
                .unwrap()
                .size(),
            384
        );
        assert!(!actor.to_string().contains("PRIVATE"));
        assert!(!actor.to_string().contains("@one.test"));
    }
    assert_ne!(
        person["publicKey"]["publicKeyPem"],
        app["publicKey"]["publicKeyPem"]
    );
    assert!(
        sqlx::query("SELECT * FROM fedis.actor_keys")
            .execute(&mut runtime)
            .await
            .is_err()
    );
    cluster.restart();
    let mut runtime = connect(&options).await.unwrap();
    let mut admin = connect(&cluster.primary()).await.unwrap();
    assert_eq!(
        document(&mut runtime, user, &[1; 32]).await.unwrap_err(),
        "local actor unavailable"
    );
    assert_eq!(
        document(&mut runtime, user, &key).await.unwrap().unwrap(),
        person
    );
    assert_eq!(
        document(&mut runtime, instance, &key)
            .await
            .unwrap()
            .unwrap(),
        app
    );
    sqlx::query("UPDATE fedis.accounts SET username='jo'")
        .execute(&mut admin)
        .await
        .unwrap();
    let renamed = document(&mut runtime, user, &key).await.unwrap().unwrap();
    assert_eq!(renamed["preferredUsername"], "jo");
    assert_eq!(renamed["publicKey"], person["publicKey"]);
    sqlx::query("UPDATE fedis.actor_keys SET sealed=(SELECT sealed FROM fedis.actor_keys WHERE actor_uri=$1) WHERE actor_uri=$2").bind(instance).bind(user).execute(&mut admin).await.unwrap();
    assert_eq!(
        document(&mut runtime, user, &key).await.unwrap_err(),
        "local actor unavailable"
    );
    sqlx::query("UPDATE fedis.accounts SET suspended=true")
        .execute(&mut admin)
        .await
        .unwrap();
    assert!(document(&mut runtime, user, &key).await.unwrap().is_none());
}
