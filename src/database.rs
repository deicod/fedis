use sqlx::{Connection, PgConnection, postgres::PgConnectOptions};
use std::time::Duration;
use tokio::time::timeout;

/// Return the checked session so subsequent work uses the same server and
/// transaction defaults. Never propagate driver details into diagnostics.
pub async fn connect(options: &PgConnectOptions) -> Result<PgConnection, &'static str> {
    timeout(Duration::from_secs(3), async {
        let mut connection = PgConnection::connect_with(options)
            .await
            .map_err(|_| "PostgreSQL connection failed")?;
        preflight(&mut connection).await?;
        Ok(connection)
    })
    .await
    .map_err(|_| "PostgreSQL connection or preflight timed out")?
}

/// Check the current transaction, including on an already-open connection.
pub async fn preflight(connection: &mut PgConnection) -> Result<(), &'static str> {
    let (version, recovery, read_only): (i32, bool, bool) = sqlx::query_as(
        "SELECT pg_catalog.current_setting('server_version_num')::int,
                pg_catalog.pg_is_in_recovery(),
                pg_catalog.current_setting('transaction_read_only')::boolean",
    )
    .fetch_one(connection)
    .await
    .map_err(|_| "PostgreSQL preflight failed")?;

    if version < 190000 {
        return Err("PostgreSQL 19 or later required");
    }
    if recovery {
        return Err("PostgreSQL server is in recovery");
    }
    if read_only {
        return Err("PostgreSQL transaction is read-only");
    }
    Ok(())
}

mod migration;

/// Initialize a writable primary and bind its canonical hostname atomically.
pub async fn migrate(options: &PgConnectOptions, domain: &str) -> Result<(), &'static str> {
    if !crate::config::canonical_host(domain) {
        return Err("FEDIS_DOMAIN must be a canonical lowercase DNS hostname");
    }
    let mut connection = connect(options).await?;
    migration::migrate(&mut connection, domain).await
}
