#![cfg(unix)]

#[allow(dead_code)]
mod support;

use fedis::database::{
    applications::{create, verify_secret},
    connect, migrate,
};
use sha2::{Digest, Sha256};
use support::Cluster;

async fn setup() -> Cluster {
    let cluster = Cluster::start(19);
    let mut admin = connect(&cluster.primary()).await.unwrap();
    sqlx::raw_sql(
        "CREATE ROLE fedis_migrator LOGIN;
         CREATE ROLE fedis_runtime LOGIN;
         CREATE ROLE fedis_operator NOLOGIN;
         CREATE ROLE example_operator LOGIN IN ROLE fedis_operator;
         CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    migrate(&cluster.primary().username("fedis_migrator"), "one.test")
        .await
        .unwrap();
    cluster
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn public_applications_preserve_metadata_and_protect_credentials() {
    let cluster = setup().await;
    let mut db = connect(&cluster.primary().username("fedis_runtime"))
        .await
        .unwrap();
    let callbacks = [
        "https://app.test/cb".to_owned(),
        "app://callback".to_owned(),
    ];
    let scopes = ["read".to_owned(), "profile".to_owned()];
    let website = Some("https://app.test");
    let first = create(&mut db, "First", website, &callbacks, &scopes)
        .await
        .unwrap();
    let second = create(&mut db, "Second", None, &callbacks, &scopes)
        .await
        .unwrap();
    assert_ne!(first.id, second.id);
    assert_ne!(first.client_id, second.client_id);
    assert!(first.client_secret() != second.client_secret());

    for (app, name, site) in [(&first, "First", website), (&second, "Second", None)] {
        let secret = app.client_secret();
        assert_eq!(secret.len(), 64);
        assert!(
            verify_secret(&mut db, &app.client_id, secret)
                .await
                .unwrap()
        );
        assert!(!verify_secret(&mut db, "unknown", secret).await.unwrap());
        let (row, digest): (String, Vec<u8>) = sqlx::query_as(
            "SELECT row_to_json(a)::text, secret_digest FROM fedis.oauth_applications a
             WHERE id = $1 AND client_id = $2 AND name = $3 AND website IS NOT DISTINCT FROM $4
               AND callbacks = $5 AND scopes = $6 AND NOT confidential",
        )
        .bind(app.id)
        .bind(&app.client_id)
        .bind(name)
        .bind(site)
        .bind(&callbacks[..])
        .bind(&scopes[..])
        .fetch_one(&mut db)
        .await
        .unwrap();
        assert!(digest == Sha256::digest(secret.as_bytes()).as_slice());
        assert!(!row.contains(secret));
        assert!(!format!("{app:?}").contains(secret));
    }
    assert!(
        !verify_secret(&mut db, &first.client_id, second.client_secret())
            .await
            .unwrap()
    );

    let duplicate = sqlx::query(
        "INSERT INTO fedis.oauth_applications (client_id, secret_digest, name, callbacks, scopes)
         SELECT client_id, secret_digest, name, callbacks, scopes FROM fedis.oauth_applications WHERE id>0 LIMIT 1",
    ).execute(&mut db).await.unwrap_err();
    assert!(duplicate.as_database_error().unwrap().is_unique_violation());
    for statement in [
        "UPDATE fedis.oauth_applications SET confidential = true",
        "INSERT INTO fedis.oauth_applications (client_id, secret_digest, name, callbacks, scopes, confidential)
         SELECT 'other', secret_digest, name, callbacks, scopes, true FROM fedis.oauth_applications LIMIT 1",
    ] {
        let error = sqlx::query(statement).execute(&mut db).await.unwrap_err();
        assert_eq!(error.as_database_error().unwrap().code().as_deref(), Some("42501"));
    }
    let error = create(&mut db, "invalid", None, &[], &scopes)
        .await
        .unwrap_err();
    assert_eq!(error, "application creation failed");
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn enrollment_is_operator_only_and_transactional() {
    use sqlx::Connection;
    let cluster = setup().await;
    let mut db = connect(&cluster.primary().username("fedis_runtime"))
        .await
        .unwrap();
    let mut operator = connect(&cluster.primary().username("example_operator"))
        .await
        .unwrap();
    let mut admin = connect(&cluster.primary()).await.unwrap();
    let mut clients = Vec::new();
    for _ in 0..2 {
        clients.push(
            create(
                &mut db,
                "Example",
                None,
                &["https://app.test/cb".into()],
                &["read".into()],
            )
            .await
            .unwrap()
            .client_id,
        );
    }
    let id = &clients[0];
    let enroll = "SELECT fedis.enroll_client($1)";
    let withdraw = "SELECT fedis.withdraw_client($1)";
    for action in [enroll, withdraw] {
        let error = sqlx::query(action)
            .bind(id)
            .execute(&mut db)
            .await
            .unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("42501")
        );
        let error = sqlx::query(action)
            .bind("unknown")
            .execute(&mut operator)
            .await
            .unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("P0002")
        );
    }
    for conn in [&mut operator, &mut db] {
        for statement in [
            "SELECT fedis.set_client_enrollment('unknown', true)",
            "DELETE FROM fedis.client_enrollment_history",
            "UPDATE fedis.oauth_applications SET grant_generation = 0",
        ] {
            let error = sqlx::query(statement)
                .execute(&mut *conn)
                .await
                .unwrap_err();
            assert_eq!(
                error.as_database_error().unwrap().code().as_deref(),
                Some("42501")
            );
        }
    }

    let state = "SELECT confidential, grant_generation FROM fedis.oauth_applications WHERE id>0 ORDER BY id";
    let mut tx = operator.begin().await.unwrap();
    sqlx::query(enroll)
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    for (action, expected) in [
        (None, (false, 0)),
        (Some(enroll), (true, 0)),
        (Some(withdraw), (false, 1)),
        (Some(enroll), (true, 1)),
    ] {
        if let Some(action) = action {
            for _ in 0..2 {
                sqlx::query(action)
                    .bind(id)
                    .execute(&mut operator)
                    .await
                    .unwrap();
            }
        }
        let rows: Vec<(bool, i64)> = sqlx::query_as(state).fetch_all(&mut db).await.unwrap();
        assert_eq!(rows, [expected, (false, 0)]);
    }
    let history: Vec<String> = sqlx::query_scalar(
        "SELECT action FROM fedis.client_enrollment_history WHERE login='example_operator'
         AND client_id=$1 AND changed_at IS NOT NULL ORDER BY action",
    )
    .bind(id)
    .fetch_all(&mut admin)
    .await
    .unwrap();
    assert_eq!(history, ["enroll", "enroll", "withdraw"]);
}
