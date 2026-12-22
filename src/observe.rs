//! Optional process-local dependency probes. Never serialize driver errors.
use serde_json::{Value, json};
use sqlx::PgPool;
use std::time::Duration;

#[derive(Default)]
struct Roles {
    http: bool,
    federation: bool,
    push: bool,
    media: bool,
}

impl Roles {
    async fn sample(&self, pool: &PgPool, domain: &str) -> Value {
        let mut sample = json!({"pool_size":pool.size(),"pool_idle":pool.num_idle(),
            "pool_limit":pool.options().get_max_connections()});
        let check = async {
            let mut conn = pool.acquire().await.ok()?;
            crate::database::check_session(&mut conn, domain)
                .await
                .ok()?;
            sqlx::query_as::<_, (bool, bool, bool, bool, bool)>(
                "SELECT coalesce(has_function_privilege(to_regprocedure('fedis.read_live_batch(bigint)'),'EXECUTE'),false),
                 coalesce(has_function_privilege(to_regprocedure('fedis.claim_jobs(text,integer)'),'EXECUTE'),false)
                 AND coalesce(has_function_privilege(to_regprocedure('fedis.publish_live_batch()'),'EXECUTE'),false),
                 coalesce(has_function_privilege(to_regprocedure('fedis.claim_deliveries(integer)'),'EXECUTE'),false),
                 coalesce(has_function_privilege(to_regprocedure('fedis.push_attempt(bigint,bigint)'),'EXECUTE'),false),
                 coalesce(has_function_privilege(to_regprocedure('fedis.media_input(bigint,bigint)'),'EXECUTE'),false)",
            )
            .fetch_one(&mut *conn)
            .await
            .ok()
        };
        let result = tokio::time::timeout(Duration::from_millis(950), check)
            .await
            .ok()
            .flatten();
        let (live, worker, federation, push, media) = result.unwrap_or_default();
        sample["database"] = json!(result.is_some());
        sample["worker"] = json!(worker);
        if self.http {
            sample["api"] = json!(result.is_some());
            sample["streaming"] = json!(live);
        }
        if self.federation {
            sample["federation"] = json!(federation);
        }
        if self.push {
            sample["push"] = json!(worker && push);
        }
        if self.media {
            sample["media_jobs"] = json!(worker && media);
        }
        sample
    }
}

/// Run alongside the service until shutdown cancels this future.
pub async fn monitor(pool: PgPool, domain: String, worker_only: bool) {
    use std::{env, io::Write};
    if env::var_os("FEDIS_OBSERVE").as_deref() != Some("1".as_ref()) {
        std::future::pending::<()>().await;
    }
    let roles = Roles {
        http: !worker_only,
        federation: env::var_os("FEDIS_ACTOR_KEY").is_some(),
        push: env::var("FEDIS_VAPID_PRIVATE_KEY").is_ok(),
        media: cfg!(all(target_os = "linux", target_arch = "x86_64"))
            && (env::var_os("FEDIS_MEDIA_ROOT").is_some()
                || env::var_os("FEDIS_MEDIA_S3_CONFIG").is_some()),
    };
    loop {
        let sample = roles.sample(&pool, &domain).await;
        // Never block the single-threaded executor on storage or log I/O.
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        let media = roles.media;
        let _ = tokio::task::spawn_blocking(move || {
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            let mut sample = sample;
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            if media {
                sample["media_list"] = json!(
                    crate::uploads::configured_store()
                        .ok()
                        .flatten()
                        .is_some_and(|store| store.scan(None).is_ok())
                );
            }
            let _ = writeln!(std::io::stderr().lock(), "{}", json!({"fedis":sample}));
        })
        .await;
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}

#[cfg(all(test, unix))]
pub(crate) async fn snapshot(admin: &mut sqlx::PgConnection) -> Value {
    let output: String = sqlx::query_scalar(include_str!("../docs/experiments/observe.sql"))
        .fetch_one(admin)
        .await
        .unwrap();
    serde_json::from_str(&output).unwrap()
}

#[cfg(all(test, unix))]
#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn isolated_signals() {
    use crate::{database, support::Cluster};
    let cluster = Cluster::start(19);
    let mut admin = database::connect(&cluster.primary()).await.unwrap();
    for sql in [
        "ALTER SYSTEM SET archive_mode='on'",
        "ALTER SYSTEM SET archive_command='false'",
    ] {
        sqlx::query(sql).execute(&mut admin).await.unwrap();
    }
    drop(admin);
    cluster.restart();
    let mut admin = database::connect(&cluster.primary()).await.unwrap();
    sqlx::raw_sql(
        "CREATE ROLE fedis_migrator LOGIN;
        CREATE ROLE fedis_runtime LOGIN;
        CREATE ROLE fedis_operator NOLOGIN;
        CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    database::migrate(&cluster.primary().username("fedis_migrator"), "one.test")
        .await
        .unwrap();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(cluster.primary().username("fedis_runtime"))
        .await
        .unwrap();
    let roles = Roles {
        http: true,
        federation: true,
        push: true,
        media: true,
    };
    // A sender still starting replay must remain visible alongside a caught-up one.
    let result: String = sqlx::query_scalar(concat!(
        "WITH pg_stat_replication(replay_lsn) AS (VALUES (pg_current_wal_lsn()), (NULL::pg_lsn)) SELECT * FROM (",
        include_str!("../docs/experiments/observe.sql"),
        ") snapshot"
    ))
        .fetch_one(&mut admin)
        .await
        .unwrap();
    let stats: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(stats["replicas"], 2);
    assert_eq!(stats["unknown_replay_positions"], 1);
    assert!(stats["max_replay_bytes"].is_number());
    let baseline = roles.sample(&pool, "one.test").await;
    for key in [
        "api",
        "streaming",
        "worker",
        "federation",
        "push",
        "media_jobs",
    ] {
        assert_eq!(baseline[key], true, "{key}");
    }
    sqlx::query("REVOKE EXECUTE ON FUNCTION fedis.read_live_batch(bigint) FROM fedis_runtime")
        .execute(&mut admin)
        .await
        .unwrap();
    let failed = roles.sample(&pool, "one.test").await;
    assert_eq!(failed["streaming"], false);
    assert_eq!(failed["worker"], true);
    assert_eq!(failed["api"], true);
    sqlx::query("GRANT EXECUTE ON FUNCTION fedis.read_live_batch(bigint) TO fedis_runtime")
        .execute(&mut admin)
        .await
        .unwrap();
    let held = pool.acquire().await.unwrap();
    let busy = Roles::default().sample(&pool, "secret.test").await;
    assert_eq!(busy["pool_idle"], 0);
    assert_eq!(busy["worker"], false);
    assert!(busy.get("api").is_none());
    assert!(!busy.to_string().contains("secret"));
    drop(held);
    sqlx::raw_sql(
        "INSERT INTO fedis.jobs(kind,work_id,run_at)
        VALUES ('private search terms',1,now()-interval '1 minute');
        SELECT pg_switch_wal();",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let stats = snapshot(&mut admin).await;
            assert!(
                stats["queues"]["other"]["overdue_seconds"]
                    .as_f64()
                    .unwrap()
                    >= 60.
            );
            assert!(!stats.to_string().contains("private"));
            if stats["archive_failed"] == true {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(roles.sample(&pool, "one.test").await["streaming"], true);
}
