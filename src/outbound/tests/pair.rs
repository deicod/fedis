//! Test processes for docs/experiments/mastodon-pair.sh. The only reachable
//! hosts are in the disposable loopback network shared with the Rails peer.
use super::*;
use crate::{database, incoming, jobs};
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::env;
use tokio::sync::watch;
use zeroize::Zeroizing;

fn transport(peer: &'static str) -> Transport {
    let mut transport = Transport::new(Default::default());
    let mut roots = RootCertStore::empty();
    roots
        .add(std::fs::read("/tmp/peer.der").unwrap().into())
        .unwrap();
    transport.tls = connector(roots);
    transport.resolve = Arc::new(move |host| {
        if host != peer {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(vec![PUBLIC.parse().unwrap()])
    });
    let target = if peer == "author.test" {
        "127.0.0.2:443"
    } else {
        "127.0.0.3:443"
    };
    transport.route = Some(Arc::new(move |_| target.parse().unwrap()));
    transport
}

// Exercise the existing handlers with one inbox lease at a time. The
// fixture can inspect receipt types through its disposable admin connection.
async fn consume(
    pool: PgPool,
    domain: String,
    mut admin: sqlx::PgConnection,
    peer: &'static str,
    signer: Signer,
) -> Result<(), sqlx::Error> {
    loop {
        let Some(job) = jobs::claim(&pool, &domain, "inbox", 1).await?.pop() else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let kind: String = sqlx::query_scalar(
            "SELECT convert_from(body,'UTF8')::jsonb->>'type' FROM fedis.inbox WHERE id=$1",
        )
        .bind(job.work_id)
        .fetch_one(&mut admin)
        .await?;
        // Tally Updates can lack a new edit timestamp. Reconcile against
        // the signed origin outside the lease completion transaction.
        if kind == "Update" {
            assert_eq!(
                discovery::reconcile_update(&pool, &transport(peer), &signer, job.work_id)
                    .await
                    .unwrap(),
                discovery::Update::Applied
            );
            assert!(job.finish(&pool, &domain, async |_| Ok(None)).await?);
            continue;
        }
        let query = match kind.as_str() {
            "Follow" => "SELECT fedis.record_follow($1)",
            "Accept" | "Reject" => {
                "SELECT fedis.record_quote_response($1) OR fedis.record_follow_decision($1)"
            }
            "Create" if domain == "author.test" => "SELECT fedis.record_vote($1)",
            "Create" => "SELECT fedis.import_note($1) IS NOT NULL",
            "Like" | "Announce" | "Undo" => "SELECT fedis.record_reaction($1)",
            "Delete" => "SELECT fedis.record_quote_response($1) OR fedis.delete_note($1)",
            _ => panic!("unexpected inbox activity"),
        };
        assert!(
            job.finish(&pool, &domain, async |tx| {
                assert!(
                    sqlx::query_scalar::<_, bool>(query)
                        .bind(job.work_id)
                        .fetch_one(&mut **tx)
                        .await?,
                    "could not apply {kind}"
                );
                Ok(None)
            })
            .await?
        );
        println!("Completed {kind}");
        // Only bootstrap the relationship. Leave the subsequent private
        // Create entirely to run_federation_worker.
        if kind == "Accept" && env::var("FEDIS_PAIR_ORDINARY").as_deref() == Ok("1") {
            std::future::pending::<()>().await;
        }
    }
}

async fn seed(admin: &mut sqlx::PgConnection, domain: &str, name: &str) -> Result<(), sqlx::Error> {
    let app = database::applications::create(
        &mut *admin,
        "pair",
        None,
        &["https://client.test/end".into()],
        &["read".into(), "write".into()],
    )
    .await
    .unwrap();
    for local in if name == "alice" {
        &["alice"][..]
    } else {
        &["bob", "carol"][..]
    } {
        let id: i64 =
            sqlx::query_scalar("SELECT fedis.provision_owner($1,$2,sha256(convert_to($2,'UTF8')))")
                .bind(format!("{local}@{domain}"))
                .bind(local)
                .fetch_one(&mut *admin)
                .await?;
        let token = Zeroizing::new(database::applications::random_value().unwrap());
        sqlx::query("INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
                SELECT sha256(convert_to($1,'UTF8')),sha256(convert_to($1||'code','UTF8')),m.id,a.id,a.grant_generation,a.callbacks[1],a.scopes
                FROM fedis.account_memberships m CROSS JOIN fedis.oauth_applications a WHERE m.user_id=$2 AND a.id=$3")
                .bind(token.as_str()).bind(id).bind(app.id).execute(&mut *admin).await?;
        std::fs::write(format!("/tmp/{local}.token"), token.as_bytes()).unwrap();
    }
    sqlx::raw_sql(
        "UPDATE fedis.users SET state='active',handoff_digest=NULL,handoff_expires_at=NULL;
            UPDATE fedis.accounts SET locked=true WHERE username='alice'",
    )
    .execute(&mut *admin)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "launched inside the isolated mastodon-pair.sh fixture"]
async fn mixed_peer() -> Result<(), sqlx::Error> {
    let Ok(role) = env::var("FEDIS_PAIR_ROLE") else {
        return Ok(());
    };
    let (domain, peer, ip, name, address) = match env::var("FEDIS_PAIR_SITE").unwrap().as_str() {
        "author" => (
            "author.test",
            "reader.test",
            "127.0.0.2",
            "alice",
            "bob@reader.test",
        ),
        "reader" => (
            "reader.test",
            "author.test",
            "127.0.0.3",
            "bob",
            "alice@author.test",
        ),
        _ => unreachable!(),
    };
    let options = PgConnectOptions::new_without_pgpass()
        .host("127.0.0.1")
        .database("pair");
    let mut admin = database::connect(&options.clone().username("postgres"))
        .await
        .unwrap();
    let key = incoming::wrapping_key().unwrap().unwrap();
    let initialize = role != "worker" && env::var_os("FEDIS_PAIR_RESUME").is_none();
    if initialize {
        sqlx::raw_sql(
            "CREATE ROLE fedis_migrator LOGIN;
            CREATE ROLE fedis_runtime LOGIN;
            CREATE ROLE fedis_operator NOLOGIN;
            CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;",
        )
        .execute(&mut admin)
        .await?;
        database::migrate(&options.clone().username("fedis_migrator"), domain)
            .await
            .unwrap();
    }
    let pool = PgPool::connect_with(options.username("fedis_runtime")).await?;
    // Discovery and incoming verification share admission in the HTTP service.
    let discovery_transport = transport(peer);
    if role != "worker" {
        let listener = TcpListener::bind((ip, 3000)).await.unwrap();
        tokio::spawn(crate::serve(
            listener,
            pool.clone(),
            domain.into(),
            std::future::pending(),
        ));
        let federation = incoming::router(
            pool.clone(),
            domain.into(),
            key.clone(),
            true,
            discovery_transport.clone(),
        );
        let listener = TcpListener::bind((ip, 3001)).await.unwrap();
        tokio::spawn(async move { axum::serve(listener, federation).await.unwrap() });
    }
    if initialize {
        seed(&mut admin, domain, name).await?;
        let signer = Signer::load(
            &mut *pool.acquire().await?,
            &format!("https://{domain}/actor"),
            &key,
        )
        .await
        .unwrap()
        .unwrap();
        let transport = discovery_transport;
        let remote = discovery::resolve(&pool, &transport, address, &signer)
            .await
            .unwrap();
        if peer == "author.test" {
            let uri: String =
                sqlx::query_scalar("SELECT actor_uri FROM fedis.account_ids WHERE id=$1")
                    .bind(remote)
                    .fetch_one(&mut admin)
                    .await?;
            let actor = url(&uri);
            let response = transport
                .send(
                    &actor,
                    Operation::Federation,
                    &actor,
                    Request::SignedGet { signer },
                )
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            let doc: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
            assert_eq!(doc["id"], uri);
            assert_eq!(doc["manuallyApprovesFollowers"], true);
        }
        println!("Resolved {address}");
        std::fs::write("/tmp/ready", []).unwrap();
    }
    if role == "api" {
        std::future::pending::<()>().await;
    }
    std::fs::write("/tmp/worker.pid", std::process::id().to_string()).unwrap();
    let signer = Signer::load(
        &mut *pool.acquire().await?,
        &format!("https://{domain}/users/{name}"),
        &key,
    )
    .await
    .unwrap()
    .unwrap();
    let (_stop, shutdown) = watch::channel(false);
    tokio::select! {
        result = jobs::run_federation_worker(pool.clone(),domain.into(),shutdown,transport(peer),key) => result.unwrap(),
        result = consume(pool,domain.into(),admin,peer,signer) => result?,
    }
    panic!("worker stopped")
}
