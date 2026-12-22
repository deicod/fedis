use sqlx::{Postgres, Transaction};

/// Schedule work once while pending. The caller commits the work record and
/// job together, or rolls back both on any error.
pub(crate) async fn enqueue(
    tx: &mut Transaction<'_, Postgres>,
    kind: &str,
    work_id: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT fedis.enqueue($1, $2)")
        .bind(kind)
        .bind(work_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}
