//! The database commits each local effect with receipt removal and job
//! completion. Release the connection before discovery or a signed read.
use super::{Lease, PgPool};
use crate::{
    actors::Signer,
    outbound::{Request, Transport, discovery},
};
use zeroize::Zeroizing;

pub(super) struct Federation {
    pub transport: Transport,
    pub key: Zeroizing<[u8; 32]>,
}

impl Federation {
    pub async fn process(
        &self,
        pool: &PgPool,
        domain: &str,
        job: &Lease,
    ) -> Result<(), sqlx::Error> {
        let mut fetched: Option<String> = None;
        let mut expected = None;
        loop {
            let mut db = pool.acquire().await?;
            crate::database::check_session(&mut db, domain)
                .await
                .map_err(|e| sqlx::Error::Protocol(e.into()))?;
            let step: Option<(String, String, Option<i64>, String)> =
                sqlx::query_as("SELECT * FROM fedis.inbox_step($1,$2,$3,$4)")
                    .bind(job.id)
                    .bind(job.generation)
                    .bind(expected)
                    .bind(fetched.as_deref())
                    .fetch_optional(&mut *db)
                    .await?;
            let Some((action, uri, revision, signer_uri)) = step else {
                return Ok(());
            };
            let signer = Signer::load(&mut db, &signer_uri, &self.key)
                .await
                .map_err(|e| sqlx::Error::Protocol(e.into()))?
                .ok_or_else(|| sqlx::Error::Protocol("instance actor unavailable".into()))?;
            drop(db);
            let request = async {
                let url = discovery::endpoint(&uri)?;
                if action == "discover" {
                    discovery::boost_author(pool, &self.transport, domain, &url, &signer).await?;
                } else {
                    let note: serde_json::Value =
                        discovery::read(&self.transport, &url, Request::SignedGet { signer })
                            .await?;
                    expected = revision;
                    fetched = Some(note.to_string());
                }
                Ok::<_, discovery::Error>(())
            };
            if request.await.is_err() {
                job.finish(pool, domain, async |_| Ok(Some(1 << job.generation.min(6))))
                    .await?;
                return Ok(());
            }
        }
    }
}
