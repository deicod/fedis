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
    // A booster cannot supply the original. Limit discovery to canonical
    // Mastodon status paths, then check both layers at the original host.
    async fn original(
        &self,
        pool: &PgPool,
        domain: &str,
        uri: &str,
        signer: Signer,
    ) -> Result<Option<String>, discovery::Error> {
        let Some((author, url)) = discovery::boost_source(uri, domain) else {
            return Ok(None);
        };
        let actor = author.as_str();
        let mut create: serde_json::Value = discovery::read(
            &self.transport,
            &url,
            Request::SignedGet {
                signer: signer.clone(),
            },
        )
        .await?;
        crate::addresses::identify(&mut create, domain);
        let note = &create["object"];
        if create["id"] != url.as_str()
            || create["type"] != "Create"
            || create["actor"] != actor
            || note["attributedTo"] != actor
            || !matches!(note["type"].as_str(), Some("Note" | "Question"))
            || note["id"] != uri
            || !crate::profiles::public_or_unlisted(&create)
            || !crate::profiles::public_or_unlisted(note)
        {
            return Ok(None);
        }
        let (id, handle) =
            discovery::boost_author(pool, &self.transport, domain, &author, &signer).await?;
        // The announcing account cannot supply the original author's profile.
        // A missing public card must not prevent importing the verified post.
        crate::profiles::refresh_actor(pool, domain, &self.transport, id, &handle, actor).await;
        Ok(Some(create.to_string()))
    }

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
                if action == "original" {
                    fetched = Some(
                        self.original(pool, domain, &uri, signer)
                            .await?
                            .unwrap_or_else(|| "null".into()),
                    );
                    return Ok(());
                }
                let url = discovery::endpoint(&uri)?;
                if action == "discover" {
                    discovery::boost_author(pool, &self.transport, domain, &url, &signer).await?;
                } else {
                    let mut note: serde_json::Value =
                        discovery::read(&self.transport, &url, Request::SignedGet { signer })
                            .await?;
                    crate::addresses::identify(&mut note, domain);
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

// Resolve at most one handle per lease, without holding the expansion lock
// during I/O. Only a verified cache binding for the written handle can add a
// recipient. A dead host must not hold up the rest of the audience forever.
pub(super) async fn mention(
    pool: &PgPool,
    domain: &str,
    job: &Lease,
    federation: Option<&Federation>,
) -> Result<bool, sqlx::Error> {
    let mut db = pool.acquire().await?;
    crate::database::check_session(&mut db, domain)
        .await
        .map_err(|e| sqlx::Error::Protocol(e.into()))?;
    let Some(address) = sqlx::query_scalar::<_, Option<String>>("SELECT fedis.next_mention($1,$2)")
        .bind(job.id)
        .bind(job.generation)
        .fetch_one(&mut *db)
        .await?
    else {
        return Ok(false);
    };
    let Some(worker) = federation else {
        drop(db);
        job.finish(pool, domain, async |_| Ok(Some(60))).await?;
        return Ok(true);
    };
    let signer = Signer::load(&mut db, &format!("https://{domain}/actor"), &worker.key)
        .await
        .map_err(|e| sqlx::Error::Protocol(e.into()))?
        .ok_or_else(|| sqlx::Error::Protocol("instance actor unavailable".into()))?;
    drop(db);
    let lookup = tokio::time::timeout(
        std::time::Duration::from_secs(8),
        discovery::resolve(pool, &worker.transport, &address, &signer),
    )
    .await;
    if matches!(
        lookup,
        Err(_)
            | Ok(Err(
                discovery::Error::Transport(_) | discovery::Error::Database
            ))
    ) && job.generation <= 2
    {
        job.finish(pool, domain, async |_| Ok(Some(2))).await?;
        return Ok(true);
    }
    job.finish(pool, domain, async |tx| {
        sqlx::query("SELECT fedis.finish_mention($1,$2,$3)")
            .bind(job.id)
            .bind(job.generation)
            .bind(&address)
            .execute(&mut **tx)
            .await?;
        Ok(Some(0))
    })
    .await?;
    Ok(true)
}
