#![cfg(unix)]

#[allow(dead_code)]
mod support;

use fedis::database::{
    account_ids::{
        AllocationError,
        Reservation::{Created, Existing},
        reserve,
    },
    connect, migrate,
};
use sqlx::Connection;
use std::time::{Duration, UNIX_EPOCH};
use support::Cluster;

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn account_reservations_survive_wrap_and_profile_removal() {
    let cluster = Cluster::start(19);
    let mut admin = connect(&cluster.primary()).await.unwrap();
    sqlx::raw_sql(
        "CREATE ROLE fedis_migrator LOGIN;
         CREATE ROLE fedis_runtime LOGIN;
         CREATE ROLE fedis_operator NOLOGIN;
         CREATE ROLE example_operator LOGIN IN ROLE fedis_operator;
         CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;
         ALTER ROLE example_operator SET search_path = pg_catalog;",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    migrate(&cluster.primary().username("fedis_migrator"), "one.test")
        .await
        .unwrap();
    let mut db = connect(&cluster.primary().username("example_operator"))
        .await
        .unwrap();
    let now = UNIX_EPOCH + Duration::from_millis(1_800_000_000_000);
    let base = 1_800_000_000_000i64 << 16;
    let actor = "https://one.test/a";
    sqlx::query("SELECT setval('fedis.account_suffix', 65535, false)")
        .execute(&mut admin)
        .await
        .unwrap();
    let mut tx = db.begin().await.unwrap();
    let Created(first) = reserve(&mut tx, actor, now).await.unwrap() else {
        panic!()
    };
    assert_eq!(first.as_i64(), base + 65535);
    let Created(second) = reserve(&mut tx, "https://one.test/b", now).await.unwrap() else {
        panic!()
    };
    assert_eq!(second.as_i64(), base);
    tx.commit().await.unwrap();

    // Stand in for a profile whose lifetime ends before the next wrap.
    sqlx::query("CREATE TABLE profiles (id bigint PRIMARY KEY REFERENCES fedis.account_ids)")
        .execute(&mut admin)
        .await
        .unwrap();
    sqlx::query("INSERT INTO profiles VALUES ($1)")
        .bind(first.as_i64())
        .execute(&mut admin)
        .await
        .unwrap();
    sqlx::query("DELETE FROM profiles")
        .execute(&mut admin)
        .await
        .unwrap();
    sqlx::query("SELECT setval('fedis.account_suffix', 131071, false)")
        .execute(&mut admin)
        .await
        .unwrap();
    let mut tx = db.begin().await.unwrap();
    let Created(third) = reserve(&mut tx, "https://one.test/c", now).await.unwrap() else {
        panic!()
    };
    assert_eq!(third.as_i64(), base + 1);
    assert_eq!(
        reserve(&mut tx, actor, now + Duration::from_secs(1)).await,
        Ok(Existing(first))
    );
    tx.commit().await.unwrap();

    sqlx::query(
        "INSERT INTO fedis.account_ids
         SELECT $1::bigint + i, 'https://one.test/' || i FROM generate_series(2, 15) i",
    )
    .bind(base)
    .execute(&mut admin)
    .await
    .unwrap();
    sqlx::query("SELECT setval('fedis.account_suffix', 196608, false)")
        .execute(&mut admin)
        .await
        .unwrap();
    let mut tx = db.begin().await.unwrap();
    let next = "https://one.test/d";
    assert_eq!(
        reserve(&mut tx, next, now).await,
        Err(AllocationError::Exhausted)
    );
    let Created(id) = reserve(&mut tx, next, now).await.unwrap() else {
        panic!()
    };
    assert_eq!(id.as_i64(), base + 16);
    tx.rollback().await.unwrap();
    let mut tx = db.begin().await.unwrap();
    assert!(matches!(reserve(&mut tx, next, now).await, Ok(Created(_))));
    tx.commit().await.unwrap();
    assert!(
        sqlx::query("DELETE FROM fedis.account_ids")
            .execute(&mut db)
            .await
            .is_err()
    );
}
