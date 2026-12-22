use super::*;
use crate::{
    database::{connect, migrate},
    support::Cluster,
};

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn competing_workers() -> Result<(), sqlx::Error> {
    let cluster = Cluster::start(19);
    let mut admin = connect(&cluster.primary()).await.unwrap();
    sqlx::raw_sql(
        "CREATE ROLE fedis_migrator LOGIN;
        CREATE ROLE fedis_runtime LOGIN;
        CREATE ROLE fedis_operator NOLOGIN;
        CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;",
    )
    .execute(&mut admin)
    .await?;
    migrate(&cluster.primary().username("fedis_migrator"), "one.test")
        .await
        .unwrap();
    sqlx::raw_sql(
        "INSERT INTO fedis.jobs(kind,work_id) SELECT 'home',n FROM generate_series(1,130) n;
         INSERT INTO fedis.jobs(kind,work_id) VALUES ('notify',1);
         CREATE TABLE public.effects (work bigint PRIMARY KEY);
         GRANT INSERT ON public.effects TO fedis_runtime;
         CREATE FUNCTION public.expire_fixture() RETURNS void LANGUAGE sql SECURITY DEFINER
            AS $$ UPDATE fedis.jobs SET lease_until = clock_timestamp() - interval '1 second'
                  WHERE kind = 'notify' $$;",
    )
    .execute(&mut admin)
    .await?;
    let pool = PgPool::connect_with(cluster.primary().username("fedis_runtime")).await?;
    assert!(claim(&pool, "home", 0).await?.is_empty());
    let (a, b) = tokio::try_join!(claim(&pool, "home", usize::MAX), claim(&pool, "home", 100))?;
    assert_eq!((a.len(), b.len()), (64, 64));
    let mut work: Vec<_> = a.iter().chain(&b).map(|job| job.work_id).collect();
    work.sort_unstable();
    assert_eq!(work, (1..=128).collect::<Vec<_>>());
    assert_eq!(claim(&pool, "home", 1).await?[0].work_id, 129);

    let old = claim(&pool, "notify", 1).await?.pop().unwrap();
    assert_eq!(old.generation, 1);
    assert!(claim(&pool, "notify", 1).await?.is_empty());
    sqlx::query("UPDATE fedis.jobs SET lease_until = clock_timestamp() + interval '30 seconds' WHERE kind='notify'")
        .execute(&mut admin).await?;
    assert!(old.renew(&pool).await?);
    assert!(sqlx::query_scalar::<_,bool>("SELECT lease_until > clock_timestamp() + interval '30 seconds' FROM fedis.jobs WHERE kind='notify'")
        .fetch_one(&mut admin).await?);

    // Force expiry after the local write. Both writes must roll back.
    assert!(
        !old.finish(&pool, async |tx| {
            sqlx::query("INSERT INTO public.effects VALUES (1)")
                .execute(&mut **tx)
                .await?;
            sqlx::query("SELECT public.expire_fixture()")
                .execute(&mut **tx)
                .await?;
            Ok(None)
        })
        .await?
    );
    assert!(old.renew(&pool).await?);
    sqlx::query("SELECT public.expire_fixture()")
        .execute(&mut admin)
        .await?;
    assert!(!old.renew(&pool).await?);
    assert!(!old.finish(&pool, async |_| panic!("expired")).await?);
    let current = claim(&pool, "notify", 1).await?.pop().unwrap();
    assert_eq!((current.id, current.generation), (old.id, 2));
    assert!(!old.renew(&pool).await?);
    assert!(!old.finish(&pool, async |_| panic!("stale")).await?);
    assert!(current.finish(&pool, async |_| Ok(Some(3600))).await?);
    assert!(!current.renew(&pool).await?);
    assert!(claim(&pool, "notify", 1).await?.is_empty());
    sqlx::query("UPDATE fedis.jobs SET run_at = clock_timestamp() WHERE kind='notify'")
        .execute(&mut admin)
        .await?;
    let retry = claim(&pool, "notify", 1).await?.pop().unwrap();
    assert_eq!(retry.generation, 3);
    assert!(
        retry
            .finish(&pool, async |tx| {
                sqlx::query("INSERT INTO public.effects VALUES (1)")
                    .execute(&mut **tx)
                    .await?;
                Ok(None)
            })
            .await?
    );
    assert!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.effects) AND NOT EXISTS(SELECT FROM fedis.jobs WHERE kind='notify')")
        .fetch_one(&mut admin).await?);
    Ok(())
}
