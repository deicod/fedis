#![cfg(unix)]
#[allow(dead_code)]
mod support;

use fedis::database::{
    accounts::{disable, provision},
    connect, migrate,
    permissions::allows,
};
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
    // Pending logins can be locked before enrollment too.
    assert!(disable(&mut runtime, sam.user_id).await.is_err());
    disable(&mut op, sam.user_id).await.unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT state='disabled' AND handoff_digest IS NULL FROM fedis.users WHERE id=$1"
        )
        .bind(sam.user_id)
        .fetch_one(&mut admin)
        .await
        .unwrap()
    );

    sqlx::raw_sql(
        "UPDATE fedis.users SET recovery_codes=ARRAY[sha256('code')], staged_password='staged',
            staged_totp='seed' WHERE email='alex@one.test';
         INSERT INTO fedis.owner_proofs SELECT sha256('proof'),membership_id,now()
            FROM fedis.provisioning_history WHERE user_id=(SELECT id FROM fedis.users WHERE email='alex@one.test');
         INSERT INTO fedis.team_invitations(inviter, recipient, account_id, role, expires_at)
            SELECT membership_id,(SELECT id FROM fedis.users WHERE email='jo@one.test'),
                account_id,'editor',now()+interval '1 hour' FROM fedis.provisioning_history
            WHERE user_id=(SELECT id FROM fedis.users WHERE email='alex@one.test');
         SELECT fedis.start_session(sha256('login'));
         SELECT fedis.start_session(sha256('recovery'));"
    ).execute(&mut admin).await.unwrap();

    let mut login = connect(&cluster.primary().username("fedis_runtime"))
        .await
        .unwrap();
    let issue = "SELECT fedis.send_recovery(sha256('recovery'),'alex@one.test',sha256('link'))";
    let sign_in =
        "SELECT owner_id FROM fedis.use_session(sha256('login'),sha256('live'),$1,'passkey')";
    let (link, session, locked) = tokio::join!(
        sqlx::query_scalar::<_, bool>(issue).fetch_one(&mut runtime),
        sqlx::query_scalar::<_, i64>(sign_in)
            .bind(alex.user_id)
            .fetch_optional(&mut login),
        disable(&mut op, alex.user_id)
    );
    link.unwrap();
    session.unwrap();
    locked.unwrap();
    assert!(
        !sqlx::query_scalar::<_, bool>(issue)
            .fetch_one(&mut runtime)
            .await
            .unwrap()
    );
    assert!(
        sqlx::query(sign_in)
            .bind(alex.user_id)
            .fetch_optional(&mut login)
            .await
            .unwrap()
            .is_none()
    );
    assert!(profiles(&mut runtime, alex.user_id).await.is_empty());
    assert_eq!(profiles(&mut runtime, jo.user_id).await, theirs);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT h.login='tester' AND h.previous_state='active' AND u.state='disabled'
            AND cardinality(u.recovery_codes)=0 AND u.recovery_link IS NULL
            AND u.staged_password IS NULL AND u.staged_totp IS NULL
            AND NOT EXISTS (SELECT FROM fedis.browser_sessions WHERE user_id=u.id)
            AND NOT EXISTS (SELECT FROM fedis.owner_proofs)
            AND NOT EXISTS (SELECT FROM fedis.team_invitations)
         FROM fedis.disablement_history h JOIN fedis.users u ON u.id=h.user_id WHERE u.id=$1"
        )
        .bind(alex.user_id)
        .fetch_one(&mut admin)
        .await
        .unwrap()
    );
}

async fn change(
    db: &mut PgConnection,
    proof: u8,
    target: i64,
    operation: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT fedis.change_membership($1, 65536, $2, $3)")
        .bind(vec![proof; 32])
        .bind(target)
        .bind(operation)
        .execute(db)
        .await?;
    Ok(())
}

async fn team() -> (Cluster, PgConnection, PgConnection, PgConnection) {
    let cluster = Cluster::start(19);
    let mut admin = connect(&cluster.primary()).await.unwrap();
    sqlx::raw_sql(
        "CREATE ROLE fedis_migrator LOGIN;
         CREATE ROLE fedis_runtime LOGIN;
         CREATE ROLE fedis_operator NOLOGIN;
         CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    migrate(&cluster.primary().username("fedis_migrator"), "one.test")
        .await
        .unwrap();
    let options = cluster.primary().username("fedis_runtime");
    let a = connect(&options).await.unwrap();
    let b = connect(&options).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids VALUES (65536,'https://one.test/users/team');
         INSERT INTO fedis.accounts VALUES (65536,'local','team');
         INSERT INTO fedis.users(email,state) VALUES ('a@one.test','active'),('b@one.test','active');
         INSERT INTO fedis.account_memberships(account_id,user_id,role)
            VALUES (65536,1,'owner'), (65536,2,'editor');
         INSERT INTO fedis.membership_permissions VALUES (2,'read_direct',true);
         INSERT INTO fedis.owner_proofs VALUES
            (decode(repeat('01',32),'hex'),1,clock_timestamp()),
            (decode(repeat('02',32),'hex'),1,clock_timestamp()-interval '5 minutes'),
            (decode(repeat('03',32),'hex'),2,clock_timestamp());"
    ).execute(&mut admin).await.unwrap();

    (cluster, admin, a, b)
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn serialized_membership_changes() {
    let (_cluster, mut admin, mut a, mut b) = team().await;
    assert!(
        sqlx::query("INSERT INTO fedis.owner_proofs VALUES ($1,1,now())")
            .bind(vec![0u8; 32])
            .execute(&mut a)
            .await
            .is_err()
    );
    for (proof, target, op) in [
        (0, 2, "owner"),
        (2, 2, "owner"),
        (3, 2, "owner"),
        (1, 1, "remove"),
        (1, 1, "editor"),
    ] {
        assert!(change(&mut a, proof, target, op).await.is_err());
    }
    sqlx::query("INSERT INTO fedis.membership_permissions VALUES (1,'read_direct',false)")
        .execute(&mut admin)
        .await
        .unwrap();
    assert!(change(&mut a, 1, 2, "transfer").await.is_err());
    sqlx::query("DELETE FROM fedis.membership_permissions WHERE membership_id=1")
        .execute(&mut admin)
        .await
        .unwrap();

    // Fail on the second half of a transfer, after the successor was promoted.
    sqlx::query(
        "ALTER TABLE fedis.account_memberships ADD CONSTRAINT fail CHECK(role <> 'manager')",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    assert!(change(&mut a, 1, 2, "transfer").await.is_err());
    assert!(allows(&mut a, 2, 2, 65536, "read_direct").await.unwrap());
    assert!(!allows(&mut a, 2, 2, 65536, "invite").await.unwrap());
    sqlx::query("ALTER TABLE fedis.account_memberships DROP CONSTRAINT fail")
        .execute(&mut admin)
        .await
        .unwrap();
    change(&mut a, 1, 2, "transfer").await.unwrap();
    assert!(allows(&mut a, 2, 2, 65536, "invite").await.unwrap());
    assert!(!allows(&mut a, 1, 1, 65536, "invite").await.unwrap());
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT count(*)=2 AND bool_or(membership_id=2 AND old_role='editor' AND new_role='owner'
          AND old_overrides='{\"read_direct\":true}' AND new_overrides='{}')
          AND NOT EXISTS (SELECT FROM fedis.membership_permissions)
          FROM fedis.membership_history"
    ).fetch_one(&mut admin).await.unwrap());

    sqlx::query("INSERT INTO fedis.owner_proofs VALUES ($1,2,now())")
        .bind(vec![4u8; 32])
        .execute(&mut admin)
        .await
        .unwrap();
    change(&mut a, 4, 1, "owner").await.unwrap();
    assert!(change(&mut a, 4, 1, "remove").await.is_err());
    sqlx::raw_sql(
        "INSERT INTO fedis.owner_proofs VALUES
        (decode(repeat('05',32),'hex'),1,now()),(decode(repeat('06',32),'hex'),2,now())",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    let (left, right) = tokio::join!(
        change(&mut a, 5, 1, "editor"),
        change(&mut b, 6, 2, "editor")
    );
    assert_ne!(left.is_ok(), right.is_ok());
    let (removed, owner_proof) = if left.is_ok() { (1, 6) } else { (2, 5) };
    assert!(
        allows(&mut a, 3 - removed, 3 - removed, 65536, "invite")
            .await
            .unwrap()
    );
    change(&mut a, owner_proof, removed, "remove")
        .await
        .unwrap();
    assert!(
        !allows(&mut a, removed, removed, 65536, "upload_media")
            .await
            .unwrap()
    );
    let replacement:i64 = sqlx::query_scalar("INSERT INTO fedis.account_memberships(account_id,user_id,role) VALUES (65536,$1,'editor') RETURNING id")
        .bind(removed).fetch_one(&mut admin).await.unwrap();
    assert_ne!(replacement, removed);
    assert!(
        !allows(&mut a, removed, removed, 65536, "upload_media")
            .await
            .unwrap()
    );
    assert!(
        allows(&mut a, removed, replacement, 65536, "upload_media")
            .await
            .unwrap()
    );
    assert!(sqlx::query_scalar::<_,bool>("SELECT EXISTS (SELECT FROM fedis.membership_history WHERE membership_id=$1 AND new_role IS NULL AND actor_user_id<>user_id)").bind(removed).fetch_one(&mut admin).await.unwrap());
}

async fn invite(db: &mut PgConnection, proof: u8, role: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT fedis.invite_member($1,65536,3,$2)")
        .bind(vec![proof; 32])
        .bind(role)
        .fetch_one(db)
        .await
}

async fn accept(db: &mut PgConnection, person: i64, id: i64) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT fedis.accept_invitation($1,$2)")
        .bind(person)
        .bind(id)
        .fetch_one(db)
        .await
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn single_use_team_invitations() {
    let (_cluster, mut admin, mut a, mut b) = team().await;
    sqlx::raw_sql(
        "INSERT INTO fedis.users(email) VALUES ('c@one.test');
         INSERT INTO fedis.owner_proofs
         SELECT decode(repeat('0'||n,32),'hex'),1,clock_timestamp() FROM generate_series(4,8) n;",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    assert!(
        sqlx::query("SELECT * FROM fedis.team_invitations")
            .execute(&mut a)
            .await
            .is_err()
    );
    assert!(invite(&mut a, 1, "editor").await.is_err());
    sqlx::query("UPDATE fedis.users SET state='active' WHERE id=3")
        .execute(&mut admin)
        .await
        .unwrap();
    for (proof, role) in [(1, "owner"), (2, "editor"), (3, "manager")] {
        assert!(invite(&mut a, proof, role).await.is_err());
    }

    let expired = invite(&mut a, 1, "editor").await.unwrap();
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT expires_at BETWEEN now()+interval '23 hours 59 minutes' AND now()+interval '24 hours'
         FROM fedis.invitation_inbox(3)"
    ).fetch_one(&mut a).await.unwrap());
    sqlx::query("UPDATE fedis.team_invitations SET expires_at=now()")
        .execute(&mut admin)
        .await
        .unwrap();
    assert!(accept(&mut b, 3, expired).await.is_err());
    assert!(invite(&mut a, 1, "manager").await.is_err());
    let denied = invite(&mut a, 4, "editor").await.unwrap();
    sqlx::query("INSERT INTO fedis.membership_permissions VALUES (1,'invite',false)")
        .execute(&mut admin)
        .await
        .unwrap();
    assert!(invite(&mut a, 5, "editor").await.is_err());
    sqlx::query("DELETE FROM fedis.membership_permissions WHERE membership_id=1")
        .execute(&mut admin)
        .await
        .unwrap();
    assert!(accept(&mut b, 3, denied).await.is_err());

    let disabled = invite(&mut a, 5, "editor").await.unwrap();
    sqlx::query("UPDATE fedis.users SET state='disabled' WHERE id=3")
        .execute(&mut admin)
        .await
        .unwrap();
    assert!(accept(&mut b, 3, disabled).await.is_err());
    sqlx::query("UPDATE fedis.users SET state='active' WHERE id=3")
        .execute(&mut admin)
        .await
        .unwrap();

    let revoked = invite(&mut a, 6, "manager").await.unwrap();
    change(&mut a, 7, 2, "transfer").await.unwrap();
    assert!(accept(&mut b, 3, revoked).await.is_err());
    sqlx::query("INSERT INTO fedis.owner_proofs VALUES ($1,2,now())")
        .bind(vec![9u8; 32])
        .execute(&mut admin)
        .await
        .unwrap();
    let valid = invite(&mut a, 9, "manager").await.unwrap();
    assert!(accept(&mut b, 1, valid).await.is_err());
    assert!(
        sqlx::query("SELECT * FROM fedis.invitation_inbox(1)")
            .fetch_optional(&mut b)
            .await
            .unwrap()
            .is_none()
    );
    assert!(profiles(&mut b, 3).await.is_empty());

    let (left, right) = tokio::join!(accept(&mut a, 3, valid), accept(&mut b, 3, valid));
    assert_ne!(left.is_ok(), right.is_ok());
    let membership = left.or(right).unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT actor_user_id=2 AND actor_membership_id=2 AND user_id=3
         AND old_role IS NULL AND new_role='manager'
         FROM fedis.membership_history WHERE membership_id=$1"
        )
        .bind(membership)
        .fetch_one(&mut admin)
        .await
        .unwrap()
    );
    assert!(
        allows(&mut a, 3, membership, 65536, "edit_profile")
            .await
            .unwrap()
    );
    assert_eq!(profiles(&mut b, 3).await.len(), 1);
    assert!(accept(&mut b, 3, valid).await.is_err());
    assert!(
        sqlx::query("SELECT * FROM fedis.team_invitations")
            .fetch_optional(&mut admin)
            .await
            .unwrap()
            .is_none()
    );
}

async fn staff_fixture() -> (Cluster, PgConnection, PgConnection, PgConnection) {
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
    let op = connect(&cluster.primary().username("tester"))
        .await
        .unwrap();
    let runtime = connect(&cluster.primary().username("fedis_runtime"))
        .await
        .unwrap();

    sqlx::raw_sql(
        "INSERT INTO fedis.users(email,state) VALUES ('a@one.test','active'),('b@one.test','active'),('c@one.test','active');
         INSERT INTO fedis.account_ids VALUES (65536,'https://one.test/team'),(65537,'https://one.test/other');
         INSERT INTO fedis.accounts VALUES (65536,'local','team'),(65537,'local','other');
         INSERT INTO fedis.account_memberships(account_id,user_id,role) VALUES
            (65536,1,'editor'),(65536,2,'editor'),(65536,3,'owner'),(65537,1,'owner');
         INSERT INTO fedis.oauth_applications(client_id,secret_digest,name,callbacks,scopes)
            VALUES ('app',sha256('secret'),'app',ARRAY['cb'],ARRAY['admin:read:reports','admin:read','read']);
         INSERT INTO fedis.browser_sessions(digest,user_id,method,authenticated_at,idle_until,ends_at)
            VALUES (sha256('session'),1,'passkey',now(),now()+interval '10 minutes',now()+interval '1 hour');"
    ).execute(&mut admin).await.unwrap();

    (cluster, admin, op, runtime)
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn staff_authority_is_personal_and_locked_until_commit() {
    use sqlx::Connection;

    let (_cluster, mut admin, mut op, mut runtime) = staff_fixture().await;

    const APPOINT: &str = "SELECT fedis.set_staff(1,1,ARRAY['read_report'],ARRAY['65537'])";
    const REMOVE: &str = "SELECT fedis.set_staff(1,NULL,NULL,NULL)";
    const SESSION: &str =
        "SELECT fedis.authorize_staff(NULL,sha256('session'),'read_report','65537')";
    const READ: &str = "INSERT INTO reads(actor) SELECT actor
        FROM fedis.authorize_staff(sha256('1'),NULL,'read_report','65537') actor
        WHERE actor IS NOT NULL";
    sqlx::query("CREATE TEMP TABLE reads(actor bigint NOT NULL)")
        .execute(&mut runtime)
        .await
        .unwrap();
    assert!(sqlx::query(APPOINT).execute(&mut runtime).await.is_err());
    assert!(
        sqlx::query("SELECT fedis.set_staff(1,2,ARRAY['read_report'],ARRAY['65537'])")
            .execute(&mut op)
            .await
            .is_err()
    );
    sqlx::query(APPOINT).execute(&mut op).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, Option<i64>>(SESSION)
            .fetch_one(&mut runtime)
            .await
            .unwrap(),
        None
    );
    sqlx::raw_sql(
        "UPDATE fedis.browser_sessions SET authenticated_at=clock_timestamp();
         INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
         SELECT sha256(i::text::bytea), sha256(('code'||i)::bytea), least(i,4), 1, 0, 'cb', ARRAY['admin:read']
         FROM generate_series(1,4) i;
         INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
         VALUES (sha256('ordinary'),sha256('ordinary_code'),1,1,0,'cb',ARRAY['read']),
                (sha256('leaf'),sha256('leaf_code'),1,1,0,'cb',ARRAY['admin:read:reports']);
         INSERT INTO fedis.authorization_codes VALUES (sha256('pending'),1,1,0,'cb',ARRAY['admin:read'],NULL,now()+interval '1 minute');"
    ).execute(&mut admin).await.unwrap();
    for (key, action, target, expected) in [
        ("1", "read_report", "65537", Some(1)),
        ("leaf", "read_report", "65537", Some(1)),
        ("2", "read_report", "65537", None),
        ("3", "read_report", "65537", None),
        ("4", "read_report", "65537", None),
        ("ordinary", "read_report", "65537", None),
        ("1", "resolve_report", "65537", None),
        ("1", "read_report", "65536", None),
    ] {
        let actor: Option<i64> =
            sqlx::query_scalar("SELECT fedis.authorize_staff(sha256($1),NULL,$2,$3)")
                .bind(key.as_bytes())
                .bind(action)
                .bind(target)
                .fetch_one(&mut runtime)
                .await
                .unwrap();
        assert_eq!(actor, expected);
    }
    assert_eq!(
        sqlx::query_scalar::<_, Option<i64>>(SESSION)
            .fetch_one(&mut runtime)
            .await
            .unwrap(),
        Some(1)
    );

    // Hold withdrawal uncommitted. A protected operation must wait and
    // see the new authorization state before writing its result.
    assert_eq!(
        sqlx::query(READ)
            .execute(&mut runtime)
            .await
            .unwrap()
            .rows_affected(),
        1
    );
    let mut withdrawal = op.begin().await.unwrap();
    sqlx::query(REMOVE).execute(&mut *withdrawal).await.unwrap();
    let mut operation = Box::pin(sqlx::query(READ).execute(&mut runtime));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut operation)
            .await
            .is_err()
    );
    withdrawal.commit().await.unwrap();
    assert_eq!(operation.await.unwrap().rows_affected(), 0);
    assert_eq!(
        sqlx::query_scalar::<_, Option<i64>>(SESSION)
            .fetch_one(&mut runtime)
            .await
            .unwrap(),
        None
    );
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT NOT EXISTS (SELECT FROM fedis.authorization_codes)
            AND NOT EXISTS (SELECT FROM fedis.user_tokens WHERE membership_id=1 AND 'read' <> ALL(scopes))
            AND EXISTS (SELECT FROM fedis.verify_token(sha256('4')) WHERE account_id=65537)
            AND EXISTS (SELECT FROM fedis.verify_token(sha256('ordinary')) WHERE account_id=65536)"
    ).fetch_one(&mut admin).await.unwrap());
    sqlx::query(APPOINT).execute(&mut op).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, Option<i64>>(SESSION)
            .fetch_one(&mut runtime)
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn staff_audit_is_atomic_and_private() {
    use sqlx::Connection;

    let (_cluster, mut admin, mut op, mut runtime) = staff_fixture().await;

    for statement in [
        "SELECT * FROM fedis.audit_events",
        "INSERT INTO fedis.audit_events DEFAULT VALUES",
        "UPDATE fedis.audit_events SET reason_code='operator'",
        "DELETE FROM fedis.audit_events",
        "TRUNCATE fedis.audit_events",
        "SELECT fedis.staff_state(1)",
        "SELECT fedis.replace_staff(1,NULL,NULL,NULL)",
    ] {
        for connection in [&mut runtime, &mut op] {
            let error = sqlx::query(statement)
                .execute(connection)
                .await
                .unwrap_err();
            assert_eq!(
                error.as_database_error().unwrap().code().as_deref(),
                Some("42501")
            );
        }
    }
    sqlx::query("SELECT fedis.set_staff(1,1,ARRAY['read_audit','read_report'],ARRAY['1','private evidence'])")
        .execute(&mut op).await.unwrap();
    sqlx::query("UPDATE fedis.browser_sessions SET authenticated_at=clock_timestamp()")
        .execute(&mut admin)
        .await
        .unwrap();
    const READ: &str = "SELECT (fedis.read_audit(NULL,sha256('session'),$1,1)).id";
    const REMOVE: &str = "SELECT fedis.set_staff(1,NULL,NULL,NULL)";
    sqlx::query("REVOKE INSERT ON fedis.audit_events FROM fedis_migrator")
        .execute(&mut admin)
        .await
        .unwrap();
    assert!(sqlx::query(REMOVE).execute(&mut op).await.is_err());
    assert!(
        sqlx::query(READ)
            .bind(1_i64)
            .execute(&mut runtime)
            .await
            .is_err()
    );
    sqlx::query("GRANT INSERT ON fedis.audit_events TO fedis_migrator")
        .execute(&mut admin)
        .await
        .unwrap();
    for (target, expected) in [(2_i64, None), (1, Some(1_i64))] {
        let result: Option<i64> = sqlx::query_scalar(READ)
            .bind(target)
            .fetch_one(&mut runtime)
            .await
            .unwrap();
        assert_eq!(result, expected);
    }
    sqlx::query(REMOVE).execute(&mut op).await.unwrap();
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT count(*)=3 AND count(DISTINCT request_id)=3
         AND bool_and(e::text !~ 'private evidence|session|secret|one.test')
         AND count(*) FILTER (WHERE action='read_audit' AND inspected_id=1 AND actor_user_id=1)=1
         AND count(*) FILTER (WHERE action='remove_staff' AND actor_login='tester'
             AND new_state IS NULL AND old_state=(SELECT new_state FROM fedis.audit_events WHERE id=1)
             AND old_state->>'membership'='1')=1 FROM fedis.audit_events e"
    ).fetch_one(&mut admin).await.unwrap());

    sqlx::query("SELECT fedis.set_staff(1,1,ARRAY['read_report'],ARRAY['65537'])")
        .execute(&mut op)
        .await
        .unwrap();
    sqlx::query("INSERT INTO fedis.owner_proofs VALUES (sha256('owner'),3,clock_timestamp())")
        .execute(&mut admin)
        .await
        .unwrap();
    // A replacement waiting for the account must not block removal
    // by holding the profile lock. Roll back so both orders can run.
    let mut owner = admin.begin().await.unwrap();
    sqlx::query("SELECT id FROM fedis.accounts WHERE id=65536 FOR UPDATE")
        .execute(&mut *owner)
        .await
        .unwrap();
    const REPLACE: &str = "SELECT fedis.set_staff(1,1,ARRAY['warn'],ARRAY['65537'])";
    let mut pending = Box::pin(sqlx::query(REPLACE).execute(&mut op));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut pending)
            .await
            .is_err()
    );
    const DROP_MEMBER: &str = "SELECT fedis.change_membership(sha256('owner'),65536,1,'remove')";
    sqlx::query(DROP_MEMBER).execute(&mut *owner).await.unwrap();
    owner.rollback().await.unwrap();
    pending.await.unwrap();

    let mut replacement = op.begin().await.unwrap();
    sqlx::query(REPLACE)
        .execute(&mut *replacement)
        .await
        .unwrap();
    let mut first_removal = runtime.begin().await.unwrap();
    let mut pending = Box::pin(sqlx::query(DROP_MEMBER).execute(&mut *first_removal));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut pending)
            .await
            .is_err()
    );
    replacement.commit().await.unwrap();
    pending.await.unwrap();
    first_removal.rollback().await.unwrap();

    let mut removal = runtime.begin().await.unwrap();
    sqlx::query(DROP_MEMBER)
        .execute(&mut *removal)
        .await
        .unwrap();
    let mut withdrawal = Box::pin(sqlx::query(REMOVE).execute(&mut op));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut withdrawal)
            .await
            .is_err()
    );
    removal.commit().await.unwrap();
    withdrawal.await.unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT action='remove_staff' AND reason_code='operator' AND old_state IS NULL
         AND new_state IS NULL FROM fedis.audit_events ORDER BY id DESC LIMIT 1"
        )
        .fetch_one(&mut admin)
        .await
        .unwrap()
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT actor_user_id=3 AND target_user_id=1 AND old_state->>'membership'='1'
         AND new_state IS NULL FROM fedis.audit_events WHERE reason_code='membership_removed'"
        )
        .fetch_one(&mut admin)
        .await
        .unwrap()
    );
}
