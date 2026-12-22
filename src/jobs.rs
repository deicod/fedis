use sqlx::{PgPool, Postgres, Transaction};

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

pub(crate) struct Lease {
    id: i64,
    pub work_id: i64,
    generation: i64,
}

/// Claim up to 64 free slots in one autocommitted statement.
pub(crate) async fn claim(
    pool: &PgPool,
    kind: &str,
    slots: usize,
) -> Result<Vec<Lease>, sqlx::Error> {
    let rows: Vec<(i64, i64, i64)> = sqlx::query_as("SELECT * FROM fedis.claim_jobs($1,$2)")
        .bind(kind)
        .bind(i32::try_from(slots).unwrap_or(i32::MAX))
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(id, work_id, generation)| Lease {
            id,
            work_id,
            generation,
        })
        .collect())
}

impl Lease {
    pub async fn renew(&self, pool: &PgPool) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar("SELECT fedis.renew_job($1,$2)")
            .bind(self.id)
            .bind(self.generation)
            .fetch_one(pool)
            .await
    }

    /// Apply only short local writes here, after external work has finished.
    /// Return None from apply for completion or Some(seconds) for retry.
    /// A false result means ownership was lost and no writes committed.
    pub async fn finish(
        &self,
        pool: &PgPool,
        apply: impl AsyncFnOnce(&mut Transaction<'_, Postgres>) -> Result<Option<u16>, sqlx::Error>,
    ) -> Result<bool, sqlx::Error> {
        let mut tx = pool.begin().await?;
        let owned: bool = sqlx::query_scalar("SELECT fedis.lock_job($1,$2)")
            .bind(self.id)
            .bind(self.generation)
            .fetch_one(&mut *tx)
            .await?;
        if !owned {
            tx.rollback().await?;
            return Ok(false);
        }
        let delay = apply(&mut tx).await?;
        let finished: bool = sqlx::query_scalar("SELECT fedis.finish_job($1,$2,$3)")
            .bind(self.id)
            .bind(self.generation)
            .bind(delay.map(i32::from))
            .fetch_one(&mut *tx)
            .await?;
        if finished {
            tx.commit().await?;
        } else {
            tx.rollback().await?;
        }
        Ok(finished)
    }
}

#[cfg(all(test, unix))]
mod tests;
