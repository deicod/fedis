use sqlx::{
    Connection, PgConnection, SqlStr,
    migrate::{MigrateError, Migration, MigrationType, Migrator},
};

// Database-local key reserved for Fedis initialization.
const LOCK: &str = "SELECT pg_catalog.pg_advisory_xact_lock(1178944585, 1)";

#[cfg_attr(
    not(all(test, unix)),
    expect(dead_code, reason = "M1-06 will integrate domain binding")
)]
pub(super) async fn migrate(connection: &mut PgConnection) -> Result<(), &'static str> {
    apply(connection)
        .await
        .map_err(|_| "PostgreSQL migration failed")
}

async fn apply(connection: &mut PgConnection) -> Result<(), MigrateError> {
    let mut tx = connection.begin().await?;
    // Finish rollback before returning even on client-side errors (for
    // example a checksum mismatch), so an idle session cannot keep the lock.
    if let Err(error) = apply_locked(&mut tx).await {
        tx.rollback().await?;
        return Err(error);
    }
    tx.commit().await?;
    Ok(())
}

async fn apply_locked(connection: &mut PgConnection) -> Result<(), MigrateError> {
    sqlx::raw_sql(
        "SET TRANSACTION ISOLATION LEVEL READ COMMITTED;
         SET LOCAL search_path = pg_catalog, pg_temp;
         SET LOCAL lock_timeout = '2s';",
    )
    .execute(&mut *connection)
    .await?;
    sqlx::query(LOCK).execute(&mut *connection).await?;

    sqlx::query(
        "SELECT 1 FROM pg_namespace WHERE nspname = 'fedis'
         AND current_user = 'fedis_migrator' AND nspowner = current_user::regrole",
    )
    .fetch_one(&mut *connection)
    .await?;

    let mut runner = Migrator::with_migrations(vec![Migration::new(
        1,
        "instance".into(),
        MigrationType::Simple,
        SqlStr::from_static(include_str!("../../migrations/0001_instance.sql")),
        false,
    )]);
    // The transaction lock covers history creation and stays held until
    // commit or rollback, so SQLx's session-level lock is unnecessary.
    runner.dangerous_set_table_name("fedis._sqlx_migrations");
    runner.set_locking(false);
    runner.run(connection).await
}

#[cfg(all(test, unix))]
#[path = "../../tests/support/mod.rs"]
#[allow(dead_code)]
mod support;

#[cfg(all(test, unix))]
mod tests {
    use super::{LOCK, migrate, support::Cluster};
    use crate::database::connect;
    use sqlx::{Connection, PgConnection};
    use std::time::Duration;

    async fn setup(cluster: &Cluster) -> PgConnection {
        let mut admin = connect(&cluster.primary()).await.unwrap();
        sqlx::raw_sql(
            "CREATE ROLE fedis_migrator LOGIN;
             CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;",
        )
        .execute(&mut admin)
        .await
        .unwrap();
        admin
    }

    #[tokio::test]
    #[ignore = "requires local Docker with postgres:19"]
    async fn concurrent_and_repeat_migrations() {
        let cluster = Cluster::start(19);
        let mut admin = setup(&cluster).await;
        sqlx::query("CREATE ROLE fedis_runtime LOGIN")
            .execute(&mut admin)
            .await
            .unwrap();
        let options = cluster.primary().username("fedis_migrator");
        let mut first = connect(&options).await.unwrap();
        let mut second = connect(&options).await.unwrap();
        tokio::try_join!(migrate(&mut first), migrate(&mut second)).unwrap();
        let before = cluster.schema();
        migrate(&mut first).await.unwrap();
        assert_eq!(before, cluster.schema());

        let mut runtime = connect(&cluster.primary().username("fedis_runtime"))
            .await
            .unwrap();
        let tables: Vec<(String, String)> = sqlx::query_as(
            "SELECT tablename, tableowner FROM pg_tables WHERE schemaname = 'fedis' ORDER BY tablename COLLATE \"C\"",
        ).fetch_all(&mut runtime).await.unwrap();
        assert_eq!(
            tables,
            [
                ("_sqlx_migrations".into(), "fedis_migrator".into()),
                ("instance".into(), "fedis_migrator".into()),
            ]
        );
        let history: Vec<(i64, bool)> =
            sqlx::query_as("SELECT version, success FROM fedis._sqlx_migrations")
                .fetch_all(&mut runtime)
                .await
                .unwrap();
        assert_eq!(history, [(1, true)]);
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM fedis.instance")
            .fetch_one(&mut runtime)
            .await
            .unwrap();
        assert_eq!(count, 0);
        assert!(migrate(&mut runtime).await.is_err());
        for statement in [
            "ALTER TABLE fedis.instance ADD COLUMN extra int",
            "CREATE TABLE fedis.extra (id int)",
            "DELETE FROM fedis._sqlx_migrations",
            "INSERT INTO fedis.instance (domain) VALUES ('runtime.test')",
        ] {
            let error = sqlx::query(statement)
                .execute(&mut runtime)
                .await
                .unwrap_err();
            assert_eq!(
                error.as_database_error().unwrap().code().as_deref(),
                Some("42501")
            );
        }

        let mut tx = first.begin().await.unwrap();
        sqlx::query("INSERT INTO fedis.instance (domain) VALUES ('one.test')")
            .execute(&mut *tx)
            .await
            .unwrap();
        for (singleton, code) in [(true, "23505"), (false, "23514")] {
            let mut savepoint = tx.begin().await.unwrap();
            let error = sqlx::query(
                "INSERT INTO fedis.instance (singleton, domain) VALUES ($1, 'two.test')",
            )
            .bind(singleton)
            .execute(&mut *savepoint)
            .await
            .unwrap_err();
            assert_eq!(
                error.as_database_error().unwrap().code().as_deref(),
                Some(code)
            );
            savepoint.rollback().await.unwrap();
        }
        tx.rollback().await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires local Docker with postgres:19"]
    async fn bounded_lock_wait_and_atomic_failure() {
        let cluster = Cluster::start(19);
        let mut admin = setup(&cluster).await;
        let mut runner = connect(&cluster.primary().username("fedis_migrator"))
            .await
            .unwrap();
        let before = cluster.schema();
        let mut blocker = admin.begin().await.unwrap();
        sqlx::query(LOCK).execute(&mut *blocker).await.unwrap();
        let error = tokio::time::timeout(Duration::from_secs(5), super::apply(&mut runner))
            .await
            .unwrap()
            .unwrap_err();
        let sqlx::migrate::MigrateError::Execute(error) = error else {
            panic!("{error}")
        };
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("55P03")
        );
        blocker.rollback().await.unwrap();

        // Missing grant target fails after CREATE TABLE.
        assert_eq!(
            migrate(&mut runner).await,
            Err("PostgreSQL migration failed")
        );
        assert_eq!(before, cluster.schema());
        sqlx::query("CREATE ROLE fedis_runtime LOGIN")
            .execute(&mut admin)
            .await
            .unwrap();
        migrate(&mut runner).await.unwrap();
        migrate(&mut runner).await.unwrap();
    }
}
