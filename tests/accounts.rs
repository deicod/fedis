#![cfg(unix)]
#[allow(dead_code)]
mod support;

use fedis::database::{accounts::provision, connect, migrate, permissions::allows};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use support::Cluster;

async fn profiles(runtime: &mut PgConnection, user: i64) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT row_to_json(m)::text FROM fedis.active_memberships($1) m ORDER BY username",
    )
    .bind(user)
    .fetch_all(runtime)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn provisioning_and_shared_profiles() {
    let cluster = Cluster::start(19);
    let mut admin = connect(&cluster.primary()).await.unwrap();
    sqlx::raw_sql(
        "CREATE ROLE fedis_migrator LOGIN;
         CREATE ROLE fedis_runtime LOGIN;
         CREATE ROLE fedis_operator NOLOGIN;
         CREATE ROLE tester LOGIN IN ROLE fedis_operator;
         CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    migrate(&cluster.primary().username("fedis_migrator"), "one.test")
        .await
        .unwrap();
    let mut op = connect(&cluster.primary().username("tester"))
        .await
        .unwrap();
    let mut runtime = connect(&cluster.primary().username("fedis_runtime"))
        .await
        .unwrap();

    let email = "alex@one.test";
    assert!(provision(&mut runtime, email, "alex").await.is_err());
    // Fail at owner insertion, then again after it. Even the URI must be reusable.
    for (add, remove) in [
        (
            "ALTER TABLE fedis.account_memberships ADD CONSTRAINT fail CHECK(false)",
            "ALTER TABLE fedis.account_memberships DROP CONSTRAINT fail",
        ),
        (
            "ALTER TABLE fedis.provisioning_history ADD CONSTRAINT fail CHECK(false)",
            "ALTER TABLE fedis.provisioning_history DROP CONSTRAINT fail",
        ),
    ] {
        sqlx::query(add).execute(&mut admin).await.unwrap();
        assert!(provision(&mut op, email, "alex").await.is_err());
        sqlx::query(remove).execute(&mut admin).await.unwrap();
    }
    assert!(
        provision(&mut op, "bad..mail@one.test", "alex")
            .await
            .is_err()
    );
    assert!(provision(&mut op, email, "../actor").await.is_err());
    let alex = provision(&mut op, email, "alex").await.unwrap();
    assert!(profiles(&mut runtime, alex.user_id).await.is_empty());
    assert_eq!(alex.handoff.len(), 64);
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT h.login = 'tester' AND u.state = 'pending' AND m.role = 'owner'
         AND u.handoff_digest = $2 AND u.handoff_expires_at = h.provisioned_at + interval '15 minutes'
         AND i.actor_uri = 'https://one.test/users/alex'
         FROM fedis.provisioning_history h JOIN fedis.users u ON u.id = h.user_id
         JOIN fedis.account_memberships m ON m.id = h.membership_id AND m.user_id = u.id AND m.account_id = h.account_id
         JOIN fedis.account_ids i ON i.id = h.account_id WHERE u.id = $1"
    ).bind(alex.user_id).bind(Sha256::digest(alex.handoff.as_bytes()).as_slice()).fetch_one(&mut admin).await.unwrap());
    assert!(provision(&mut op, email, "project").await.is_err());
    assert!(provision(&mut op, "jo@one.test", "alex").await.is_err());
    let jo = provision(&mut op, "jo@one.test", "project").await.unwrap();
    for db in [&mut op, &mut runtime] {
        assert!(
            sqlx::query("SELECT email, handoff_digest FROM fedis.users")
                .execute(db)
                .await
                .is_err()
        );
    }

    sqlx::raw_sql(
        "UPDATE fedis.users SET state='active', handoff_digest=NULL, handoff_expires_at=NULL;
         INSERT INTO fedis.account_memberships(account_id,user_id,role)
         SELECT a.id,u.id,'editor' FROM fedis.accounts a, fedis.users u
         WHERE a.username='project' AND u.email='alex@one.test';
         INSERT INTO fedis.account_ids VALUES (65536,'https://remote.test/a'),(65537,'https://one.test/actor');
         INSERT INTO fedis.accounts VALUES (65536,'remote','a'),(65537,'instance','actor');"
    ).execute(&mut admin).await.unwrap();
    for stmt in [
        "INSERT INTO fedis.account_memberships(account_id,user_id,role) SELECT account_id,user_id,'manager' FROM fedis.account_memberships",
        "INSERT INTO fedis.account_memberships(account_id,user_id,role) SELECT 65536,id,'editor' FROM fedis.users",
        "INSERT INTO fedis.account_memberships(account_id,user_id,role) SELECT 65537,id,'editor' FROM fedis.users",
        "UPDATE fedis.account_memberships SET id=DEFAULT",
        "UPDATE fedis.account_memberships SET user_id=(SELECT id FROM fedis.users WHERE email='jo@one.test') WHERE account_id=(SELECT id FROM fedis.accounts WHERE username='alex')",
    ] {
        assert!(sqlx::query(stmt).execute(&mut admin).await.is_err());
    }
    let mine = profiles(&mut runtime, alex.user_id).await;
    let theirs = profiles(&mut runtime, jo.user_id).await;
    assert_eq!(mine.len(), 2);
    assert_eq!(theirs.len(), 1);
    for (row, name, role) in [
        (&mine[0], "alex", "owner"),
        (&mine[1], "project", "editor"),
        (&theirs[0], "project", "owner"),
    ] {
        let data: serde_json::Value = serde_json::from_str(row).unwrap();
        assert_eq!(data.as_object().unwrap().len(), 4);
        assert!(data["membership_id"].is_i64() && data["account_id"].is_i64());
        assert_eq!(data["username"], name);
        assert_eq!(data["role"], role);
    }

    // Give the same editor two profiles with different exceptions.
    let sam = provision(&mut op, "sam@one.test", "other").await.unwrap();
    let (other, second): (i64, i64) = sqlx::query_as(
        "INSERT INTO fedis.account_memberships(account_id,user_id,role)
         SELECT account_id,$1,'editor' FROM fedis.account_memberships WHERE user_id=$2
         RETURNING account_id,id",
    )
    .bind(alex.user_id)
    .bind(sam.user_id)
    .fetch_one(&mut admin)
    .await
    .unwrap();
    let (project, first): (i64, i64) = sqlx::query_as(
        "SELECT account_id,id FROM fedis.account_memberships WHERE user_id=$1 AND role='editor' AND id<>$2"
    ).bind(alex.user_id).bind(second).fetch_one(&mut admin).await.unwrap();
    let insert = "INSERT INTO fedis.membership_permissions VALUES ($1,$2,true)";
    for action in ["edit_profile", "manage_memberships"] {
        assert!(
            sqlx::query(insert)
                .bind(first)
                .bind(action)
                .execute(&mut runtime)
                .await
                .is_err()
        );
    }
    assert!(
        sqlx::query(insert)
            .bind(first)
            .bind("unknown")
            .execute(&mut admin)
            .await
            .is_err()
    );
    sqlx::query(insert)
        .bind(first)
        .bind("edit_profile")
        .execute(&mut admin)
        .await
        .unwrap();
    for (user, membership, account, expected) in [
        (alex.user_id, first, project, true),
        (alex.user_id, second, other, false),
        (alex.user_id, first, other, false),
        (jo.user_id, first, project, false),
    ] {
        assert_eq!(
            allows(&mut runtime, user, membership, account, "edit_profile")
                .await
                .unwrap(),
            expected
        );
    }
    sqlx::query("DELETE FROM fedis.membership_permissions WHERE membership_id=$1")
        .bind(first)
        .execute(&mut admin)
        .await
        .unwrap();
    assert!(
        !allows(&mut runtime, alex.user_id, first, project, "edit_profile")
            .await
            .unwrap()
    );
}
