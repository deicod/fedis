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

/// Tell the operator on stderr why a request or a job failed. PostgreSQL quotes
/// rows in its messages, so only name the kind of error. Without one the time
/// ran out.
pub(crate) fn report(task: &str, error: Option<&sqlx::Error>) {
    eprintln!("{task} failed: {}", cause(error));
}

pub(crate) fn cause(error: Option<&sqlx::Error>) -> String {
    match error {
        None => "out of time".into(),
        Some(sqlx::Error::Database(e)) => {
            format!("PostgreSQL error {}", e.code().as_deref().unwrap_or("?"))
        }
        Some(sqlx::Error::PoolTimedOut) => "no free connection".into(),
        Some(_) => "no usable answer from PostgreSQL".into(),
    }
}

pub mod account_ids;
pub mod accounts;
pub mod applications;
mod migration;
pub mod permissions;

/// Initialize a writable primary and bind its canonical hostname atomically.
pub async fn migrate(options: &PgConnectOptions, domain: &str) -> Result<(), &'static str> {
    if !crate::config::canonical_host(domain) {
        return Err("FEDIS_DOMAIN must be a canonical lowercase DNS hostname");
    }
    let mut connection = connect(options).await?;
    migration::migrate(&mut connection, domain).await
}

/// Validate a single pooled session for startup or readiness. The caller
/// sets the deadline, including acquisition. Never run the migrator here.
pub async fn check(pool: &sqlx::PgPool, domain: &str) -> Result<(), &'static str> {
    let mut connection = pool
        .acquire()
        .await
        .map_err(|_| "PostgreSQL connection failed")?;
    check_session(&mut connection, domain).await
}

pub(crate) async fn check_session(
    connection: &mut PgConnection,
    domain: &str,
) -> Result<(), &'static str> {
    check_role(connection, domain, false).await
}

pub async fn check_operator(
    connection: &mut PgConnection,
    domain: &str,
) -> Result<(), &'static str> {
    check_role(connection, domain, true).await
}

async fn check_role(
    connection: &mut PgConnection,
    domain: &str,
    operator: bool,
) -> Result<(), &'static str> {
    preflight(connection).await?;
    if operator {
        let authorized: bool = sqlx::query_scalar(
            "SELECT current_user=session_user
            AND session_user NOT IN ('fedis_runtime','fedis_migrator')
            AND pg_has_role(session_user,'fedis_operator','USAGE')
            AND NOT pg_has_role(session_user,'fedis_runtime','MEMBER')
            AND NOT pg_has_role(session_user,'fedis_migrator','MEMBER')",
        )
        .fetch_one(&mut *connection)
        .await
        .map_err(|_| "operator check failed")?;
        if !authorized {
            return Err("admin requires a dedicated operator login");
        }
    }

    // Hash the embedded SQL once. Recomputing every checksum for concurrent
    // discovery probes blocks the single-threaded server's readiness timer.
    static EXPECTED: std::sync::LazyLock<Vec<sqlx::migrate::Migration>> =
        std::sync::LazyLock::new(migration::migrations);
    // Read live history and binding in one snapshot, even during a release.
    let expected = &*EXPECTED;
    let versions: Vec<_> = expected.iter().map(|m| m.version).collect();
    let checksums: Vec<_> = expected.iter().map(|m| m.checksum.as_ref()).collect();
    let (runtime, compatible, stored): (bool, bool, Option<String>) = sqlx::query_as(
        "SELECT current_user = 'fedis_runtime' AND session_user = 'fedis_runtime'
                AND NOT pg_has_role(session_user,'fedis_operator','MEMBER'),
                (SELECT coalesce(bool_and(success)
                        AND array_agg(version ORDER BY version) = $1
                        AND array_agg(checksum ORDER BY version) = $2, false)
                 FROM fedis._sqlx_migrations),
                (SELECT domain FROM fedis.instance WHERE singleton)",
    )
    .bind(versions)
    .bind(checksums)
    .fetch_one(connection)
    .await
    .map_err(|_| "PostgreSQL schema check failed")?;
    if !operator && !runtime {
        return Err("serve requires the fedis_runtime role");
    }
    if !compatible {
        return Err("incompatible PostgreSQL migration history");
    }
    if stored.as_deref() != Some(domain) {
        return Err("FEDIS_DOMAIN does not match the stored instance domain");
    }
    Ok(())
}
