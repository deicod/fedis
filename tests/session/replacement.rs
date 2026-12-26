use super::*;
use fedis::database::accounts::disable;
use sqlx::Connection;
use std::time::{Duration, Instant};

#[tokio::test]
#[ignore = "requires local Docker with postgres:19, Python 3 and openssl"]
async fn replace_lost_passkey() {
    run(Scenario::Recovery).await
}

const EMAIL: &str = "jo@fedis.test";

pub(super) async fn enroll(
    clients: &mut Browsers,
    mail: &LocalMail,
    operator: &mut PgConnection,
    jar: u8,
    name: &str,
) -> (i64, Device) {
    let email = format!("{name}@fedis.test");
    let user = provision(operator, &email, name).await.unwrap();
    clients.post(
        jar,
        json!({"action":"mail","email":email,"handoff":user.handoff}),
        204,
    );
    let options = clients.post(
        jar,
        json!({
            "action":"register","email":email,"handoff":user.handoff,
            "confirmation":mail.take(&email).unwrap()
        }),
        200,
    );
    let (mut device, reg) = Device::register(options, true);
    clients.finish(jar, &reg, 204);
    device.login(clients, jar);
    (user.user_id, device)
}

fn redeem(browser: &mut Browsers, mail: &LocalMail, code: &Value) {
    browser.post(0, json!({"action":"link","email":EMAIL}), 204);
    let link = mail.take(EMAIL).unwrap();
    browser.post(0, json!({"action":"redeem","email":EMAIL,"link":link}), 403);
    browser.post(0, json!({"action":"replace"}), 403);
    browser.post(
        0,
        json!({"action":"redeem","email":EMAIL,"link":link,"code":code}),
        204,
    );
}

fn replacement(browser: &mut Browsers) -> (Device, Value) {
    let options = browser.post(0, json!({"action":"replace"}), 200);
    let (mut device, reg) = Device::register(options, true);
    let confirm = browser.post(0, json!({"action":"finish","credential":reg}), 200);
    let proof = device.sign(confirm, ORIGIN, "fedis.test", true);
    (device, proof)
}

async fn grants(admin: &mut PgConnection) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM fedis.authorization_codes),
            (SELECT count(*) FROM fedis.user_tokens),
            (SELECT count(*) FROM fedis.account_memberships m JOIN fedis.users u ON u.id=m.user_id
             WHERE u.email='alex@fedis.test' AND EXISTS (SELECT FROM fedis.verify_token(sha256(m.id::text::bytea))))",
    ).fetch_one(admin).await.unwrap()
}

pub(super) async fn exercise(
    port: u16,
    mail: LocalMail,
    mut operator: PgConnection,
    mut admin: PgConnection,
) {
    let mut clients = Browsers::start(port);
    let (jo, mut old) = enroll(&mut clients, &mail, &mut operator, 0, "jo").await;
    enroll(&mut clients, &mail, &mut operator, 1, "alex").await;
    sqlx::raw_sql(
        "INSERT INTO fedis.account_memberships(account_id,user_id,role)
            SELECT h.account_id,u.id,'editor' FROM fedis.provisioning_history h, fedis.users u
            WHERE h.user_id <> u.id AND u.email='jo@fedis.test';
         INSERT INTO fedis.oauth_applications(client_id,secret_digest,name,callbacks,scopes)
            VALUES ('client',sha256('secret'),'app','{test}','{read}');
         INSERT INTO fedis.authorization_codes
            SELECT sha256(('code'||m.id)::bytea),m.id,a.id,0,'test',a.scopes,NULL,now()+interval '1 minute'
            FROM fedis.account_memberships m JOIN fedis.oauth_applications a ON a.id>0;
         INSERT INTO fedis.user_tokens
            SELECT sha256(m.id::text::bytea),sha256(('used'||m.id)::bytea),m.id,a.id,0,'test',NULL,a.scopes
            FROM fedis.account_memberships m JOIN fedis.oauth_applications a ON a.id>0;
         INSERT INTO fedis.pending_authorizations(digest,session_digest,application_id,
            grant_generation,callback,scopes,require_login,created_at,expires_at)
            SELECT sha256(s.digest),s.digest,a.id,0,'test',a.scopes,false,now(),now()+interval '1 minute'
            FROM fedis.browser_sessions s JOIN fedis.oauth_applications a ON a.id>0 WHERE s.user_id IS NOT NULL;
         UPDATE fedis.users SET active_password='old', staged_password='staged', staged_totp='pending',
            staged_session=(SELECT digest FROM fedis.browser_sessions WHERE user_id=users.id),
            totp='seed', totp_step=1 WHERE email='jo@fedis.test';
         INSERT INTO fedis.passkeys SELECT sha256(n::text::bytea),id,'key',true
            FROM fedis.users,generate_series(1,9) n WHERE email='jo@fedis.test';
         SELECT fedis.start_session(sha256('pending'));
         SELECT fedis.begin_mfa(sha256('pending'),'jo@fedis.test','old');"
    ).execute(&mut admin).await.unwrap();

    let mut browser = Browsers::start(port);
    let codes = clients.post(0, json!({"action":"codes"}), 200);
    clients.post(0, json!({"action":"replace"}), 403);
    redeem(&mut browser, &mail, &codes["codes"][0]);
    let (_, stale) = replacement(&mut browser);
    browser.post(0, json!({"action":"link","email":EMAIL}), 204);
    browser.finish(0, &stale, 403);
    redeem(&mut browser, &mail, &codes["codes"][1]);
    let (_, expired) = replacement(&mut browser);
    sqlx::query("UPDATE fedis.recovery_interactions SET expires_at=now()")
        .execute(&mut admin)
        .await
        .unwrap();
    browser.finish(0, &expired, 403);
    redeem(&mut browser, &mail, &codes["codes"][2]);
    let (_, invalid) = Device::register(browser.post(0, json!({"action":"replace"}), 200), false);
    browser.finish(0, &invalid, 403);
    let (_, mut bad) = replacement(&mut browser);
    bad["response"]["signature"] = json!("AA");
    browser.finish(0, &bad, 403);

    // Force the last write to fail after removing old keys, sessions and grants.
    sqlx::query(
        "ALTER TABLE fedis.users ADD CONSTRAINT fail_notice CHECK (NOT recovery_notice_pending)",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    let (_, proof) = replacement(&mut browser);
    browser.finish(0, &proof, 403);
    sqlx::query("ALTER TABLE fedis.users DROP CONSTRAINT fail_notice")
        .execute(&mut admin)
        .await
        .unwrap();
    browser.finish(0, &proof, 403);
    assert!(mail.take(EMAIL).is_none());
    assert_eq!(grants(&mut admin).await, (3, 3, 1));
    clients.post(0, json!({"action":"inbox"}), 200);
    old.login(&mut browser, 1);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT active_password='old' AND totp IS NOT NULL AND cardinality(recovery_codes)=7
            AND (SELECT count(*) FROM fedis.pending_authorizations)=2
            AND (SELECT count(*) FROM fedis.passkeys WHERE user_id=$1)=10
            AND EXISTS (SELECT FROM fedis.browser_sessions WHERE pending_user=$1)
         FROM fedis.users WHERE id=$1"
        )
        .bind(jo)
        .fetch_one(&mut admin)
        .await
        .unwrap()
    );

    let (mut new, proof) = replacement(&mut browser);
    assert_ne!(old.handle, new.handle);
    browser.finish(0, &proof, 204);
    assert!(mail.take(EMAIL).unwrap().starts_with("Account recovered."));
    assert_eq!(grants(&mut admin).await, (1, 1, 1));
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT active_password IS NULL AND staged_password IS NULL AND staged_session IS NULL
            AND totp IS NULL AND staged_totp IS NULL AND cardinality(recovery_codes)=0
            AND recovery_link IS NULL AND NOT recovery_notice_pending
            AND (SELECT count(*) FROM fedis.passkeys WHERE user_id=$1)=1
            AND (SELECT count(*) FROM fedis.account_memberships WHERE user_id=$1)=2
            AND NOT EXISTS (SELECT FROM fedis.browser_sessions WHERE user_id=$1 OR pending_user=$1)
            AND (SELECT count(*) FROM fedis.pending_authorizations)=1
            AND NOT EXISTS (SELECT FROM fedis.recovery_interactions)
         FROM fedis.users WHERE id=$1"
        )
        .bind(jo)
        .fetch_one(&mut admin)
        .await
        .unwrap()
    );
    clients.send(json!([0, null, null, null]), 403);
    browser.send(json!([1, null, null, null]), 403);
    clients.post(1, json!({"action":"inbox"}), 200);
    browser.post(0, json!({"action":"codes"}), 403);
    browser.post(0, json!({"action":"link","email":EMAIL}), 204);
    assert!(mail.take(EMAIL).is_none());
    let refused = old.assertion(&mut browser, 0, ORIGIN, "fedis.test", true);
    browser.finish(0, &refused, 403);
    new.login(&mut browser, 0);

    let fresh = browser.post(0, json!({"action":"codes"}), 200);
    redeem(&mut clients, &mail, &fresh["codes"][0]);
    let (_, proof) = replacement(&mut clients);
    let token = clients.token(0);
    // Hold disablement uncommitted until the other connection tries to lock
    // the login with a valid signed assertion and the old interaction.
    let mut tx = operator.begin().await.unwrap();
    disable(&mut tx, jo).await.unwrap();
    let race = tokio::task::spawn_blocking(move || {
        clients
            .request(
                json!([0,null,{"action":"finish","credential":proof},ORIGIN,"/passkeys",token]),
            )
            .0
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while !sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT FROM pg_stat_activity WHERE usename='fedis_runtime'
            AND wait_event_type='Lock' AND query LIKE '%recovery_context%')",
    )
    .fetch_one(&mut admin)
    .await
    .unwrap()
    {
        assert!(Instant::now() < deadline, "replacement never blocked");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tx.commit().await.unwrap();
    assert_eq!(race.await.unwrap(), 403);
    assert!(mail.take(EMAIL).is_none());
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT state='disabled' AND NOT EXISTS (SELECT FROM fedis.browser_sessions WHERE user_id=$1)
            AND NOT EXISTS (SELECT FROM fedis.recovery_interactions WHERE person=$1)
         FROM fedis.users WHERE id=$1"
    ).bind(jo).fetch_one(&mut admin).await.unwrap());
}
