#![cfg(unix)]
mod support;

use fedis::database::{connect, preflight};
use sqlx::{Connection, postgres::PgConnectOptions};
use std::{os::unix::net::UnixListener, time::Duration};
use support::Cluster;

async fn rejected(options: PgConnectOptions, expected: &str) {
    let Err(error) = connect(&options).await else {
        panic!("unexpectedly accepted connection");
    };
    assert_eq!(error, expected);
    assert!(!format!("{error:?}").contains("synthetic-secret"));
}

#[tokio::test]
async fn unavailable_and_unresponsive_servers() {
    let directory = tempfile::tempdir().unwrap();
    let options = support::options(directory.path());
    rejected(options.clone(), "PostgreSQL connection failed").await;

    let _listener = UnixListener::bind(directory.path().join(".s.PGSQL.5432")).unwrap();
    tokio::time::timeout(
        Duration::from_secs(5),
        rejected(options, "PostgreSQL connection or preflight timed out"),
    )
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:18"]
async fn reject_old_primary() {
    let cluster = Cluster::start(18);
    let before = cluster.schema();
    assert_eq!(
        fedis::database::migrate(&cluster.primary(), "one.test").await,
        Err("PostgreSQL 19 or later required")
    );
    assert_eq!(before, cluster.schema());
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn require_writable_primary() {
    let cluster = Cluster::start(19);
    let before = cluster.schema();
    let mut primary = connect(&cluster.primary()).await.unwrap();
    let mut transaction = primary.begin().await.unwrap();
    sqlx::query("SET TRANSACTION READ ONLY")
        .execute(&mut *transaction)
        .await
        .unwrap();
    assert_eq!(
        preflight(&mut transaction).await,
        Err("PostgreSQL transaction is read-only")
    );
    transaction.rollback().await.unwrap();

    rejected(
        cluster
            .primary()
            .options([("default_transaction_read_only", "on")]),
        "PostgreSQL transaction is read-only",
    )
    .await;
    rejected(cluster.standby(), "PostgreSQL server is in recovery").await;
    assert_eq!(before, cluster.schema());
}
