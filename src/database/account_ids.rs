use sqlx::{Postgres, Transaction};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AccountId(i64);

impl AccountId {
    pub fn as_i64(self) -> i64 {
        self.0
    }
}

impl serde::Serialize for AccountId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.to_string())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Reservation {
    Created(AccountId),
    Existing(AccountId),
}

#[derive(Debug, PartialEq, Eq)]
pub enum AllocationError {
    InvalidTime,
    Exhausted,
    Database,
}

fn milliseconds(now: SystemTime) -> Result<i64, AllocationError> {
    now.duration_since(UNIX_EPOCH)
        .ok()
        .map(|elapsed| elapsed.as_millis())
        .filter(|ms| (1..1 << 47).contains(ms))
        .map(|ms| ms as i64)
        .ok_or(AllocationError::InvalidTime)
}

/// Reserve a verified actor URI in the profile creation transaction.
/// Only Created permits a new profile. Publish the ID after commit.
pub async fn reserve(
    tx: &mut Transaction<'_, Postgres>,
    actor_uri: &str,
    now: SystemTime,
) -> Result<Reservation, AllocationError> {
    let (id, created): (i64, bool) =
        sqlx::query_as("SELECT account_id, created FROM fedis.reserve_account_id($1, $2)")
            .bind(actor_uri)
            .bind(milliseconds(now)?)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|_| AllocationError::Database)?
            .ok_or(AllocationError::Exhausted)?;

    Ok(if created {
        Reservation::Created(AccountId(id))
    } else {
        Reservation::Existing(AccountId(id))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn decimal_strings_preserve_all_bits() {
        for n in [9_007_199_254_740_993, i64::MAX] {
            assert_eq!(serde_json::to_value(AccountId(n)).unwrap(), n.to_string());
        }
    }

    #[test]
    fn timestamp_must_fit_positive_47_bits() {
        let tick = Duration::from_millis(1);
        let limit = UNIX_EPOCH + Duration::from_millis(1 << 47);
        for invalid in [UNIX_EPOCH - tick, UNIX_EPOCH, limit] {
            assert_eq!(milliseconds(invalid), Err(AllocationError::InvalidTime));
        }
        assert_eq!(milliseconds(UNIX_EPOCH + tick), Ok(1));
        assert_eq!(milliseconds(limit - tick), Ok((1 << 47) - 1));
    }
}
