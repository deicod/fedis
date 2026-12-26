use super::*;
use fedis::{
    LocalMail,
    database::accounts::{provision, reissue},
};
use serde_json::Value;
use sqlx::PgConnection;
use webauthn_authenticator_rs::{WebauthnAuthenticator, softpasskey::SoftPasskey};

impl Browsers {
    fn token(&mut self, jar: u8) -> String {
        let (_, body, _) = self.send(json!([jar, null, null, null]), 200);
        form(&body)[5..].to_string()
    }
    fn post(&mut self, jar: u8, data: Value, status: u16) -> Value {
        let token = self.token(jar);
        let path = match data["action"].as_str().unwrap() {
            "inbox" | "invite" | "accept" | "change" => "/team",
            "enroll" | "confirm" | "complete" => "/totp",
            "stage" | "verify" => "/password",
            "codes" | "link" | "redeem" => "/recovery",
            "list" | "remove_key" | "remove_password" => "/access",
            _ => "/passkeys",
        };
        let (_, body, _) = self.send(json!([jar, null, data, ORIGIN, path, token]), status);
        if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&body).unwrap()
        }
    }

    fn finish(&mut self, jar: u8, credential: &Value, status: u16) {
        self.post(
            jar,
            json!({"action":"finish","credential":credential}),
            status,
        );
    }
}

// SoftPasskey provides UV, signatures and counters but no resident storage.
// Simulate credential discovery by remembering the handle and ID here.
struct Device {
    token: SoftPasskey,
    handle: Value,
    id: Value,
}

impl Device {
    fn register(mut options: Value, verified: bool) -> (Self, Value) {
        let handle = options["publicKey"]["user"]["id"].clone();
        let selection = &mut options["publicKey"]["authenticatorSelection"];
        assert_eq!(selection["residentKey"], "required");
        assert_eq!(selection["userVerification"], "required");
        selection["requireResidentKey"] = json!(false);
        selection["residentKey"] = json!("discouraged");
        if !verified {
            selection["userVerification"] = json!("discouraged");
        }
        let mut token = SoftPasskey::new(true);
        let credential = token
            .do_registration(
                ORIGIN.parse().unwrap(),
                serde_json::from_value(options).unwrap(),
            )
            .unwrap();
        let credential = json!(credential);
        (
            Self {
                token,
                handle,
                id: credential["rawId"].clone(),
            },
            credential,
        )
    }
    fn assertion(
        &mut self,
        clients: &mut Browsers,
        jar: u8,
        origin: &str,
        rp: &str,
        verified: bool,
    ) -> Value {
        let options = clients.post(jar, json!({"action":"login"}), 200);
        self.sign(options, origin, rp, verified)
    }
    fn sign(&mut self, mut options: Value, origin: &str, rp: &str, verified: bool) -> Value {
        let pk = &mut options["publicKey"];
        assert_eq!(pk["rpId"], "fedis.test");
        pk["rpId"] = json!(rp);
        assert_eq!(pk["userVerification"], "required");
        if !verified {
            pk["userVerification"] = json!("discouraged");
        }
        pk["allowCredentials"] = json!([{"id":self.id,"type":"public-key"}]);
        let assertion = self
            .token
            .do_authentication(
                origin.parse().unwrap(),
                serde_json::from_value(options).unwrap(),
            )
            .unwrap();
        let mut credential = json!(assertion);
        credential["response"]["userHandle"] = self.handle.clone();
        credential
    }
    fn login(&mut self, clients: &mut Browsers, jar: u8) {
        let before = clients.token(jar);
        let assertion = self.assertion(clients, jar, ORIGIN, "fedis.test", true);
        clients.finish(jar, &assertion, 204);
        assert!(clients.token(jar) != before);
        clients.finish(jar, &assertion, 403);
        assert!(
            clients
                .send(json!([jar, null, null, null]), 200)
                .1
                .contains("Signed in")
        );
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19, Python 3 and openssl"]
async fn verified_passkeys() {
    run(Scenario::Passkeys).await
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19, Python 3 and openssl"]
async fn security_keys() {
    run(Scenario::Keys).await
}

mod access;
mod replacement;

enum Scenario {
    Passkeys,
    Keys,
    Recovery,
    Removal,
    Repeat,
}

async fn run(scenario: Scenario) {
    let cluster = support::Cluster::start(19);
    let mut admin = connect(&cluster.primary()).await.unwrap();
    sqlx::raw_sql("CREATE ROLE fedis_migrator LOGIN; CREATE ROLE fedis_runtime LOGIN; CREATE ROLE fedis_operator LOGIN; CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;").execute(&mut admin).await.unwrap();
    migrate(&cluster.primary().username("fedis_migrator"), "fedis.test")
        .await
        .unwrap();
    let operator = connect(&cluster.primary().username("fedis_operator"))
        .await
        .unwrap();
    let pool = PgPool::connect_with(cluster.primary().username("fedis_runtime"))
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mail = LocalMail::default();
    tokio::spawn(fedis::serve_with_factors(
        listener,
        pool,
        "fedis.test".into(),
        mail.clone(),
        Some([42; 32]),
        std::future::pending(),
    ));
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || match scenario {
        Scenario::Recovery => handle.block_on(replacement::exercise(port, mail, operator, admin)),
        Scenario::Removal => handle.block_on(access::exercise(port, mail, operator)),
        Scenario::Repeat => handle.block_on(access::repeat(port, mail, operator, admin)),
        Scenario::Passkeys | Scenario::Keys => handle.block_on(exercise_passkeys(
            Browsers::start(port),
            port,
            mail,
            operator,
            admin,
            matches!(scenario, Scenario::Keys),
        )),
    })
    .await
    .unwrap();
}

async fn exercise_passkeys(
    mut clients: Browsers,
    port: u16,
    mail: LocalMail,
    mut operator: PgConnection,
    mut admin: PgConnection,
    keys: bool,
) {
    let email = "alex@fedis.test";
    let alex = provision(&mut operator, email, "alex").await.unwrap();
    let profile: String = sqlx::query_scalar(
        "SELECT account_id::text FROM fedis.provisioning_history WHERE user_id=$1",
    )
    .bind(alex.user_id)
    .fetch_one(&mut admin)
    .await
    .unwrap();
    let request = json!({"action":"mail","email":email,"handoff":alex.handoff});
    clients.send(
        json!([0, null, request, ORIGIN, "/passkeys", "forged"]),
        403,
    );
    clients.post(0, request.clone(), 204);
    let proof = mail.take(email).unwrap();
    let start =
        json!({"action":"register","email":email,"handoff":alex.handoff,"confirmation":proof});
    clients.post(
        0,
        json!({"action":"register","email":email,"confirmation":proof}),
        403,
    );
    clients.post(
        0,
        json!({"action":"register","email":email,"handoff":alex.handoff}),
        403,
    );
    clients.post(1, start.clone(), 403);
    let (_, response) = Device::register(clients.post(0, start.clone(), 200), true);
    clients.post(0, request.clone(), 204);
    clients.finish(0, &response, 403);
    clients.post(0, start, 403);
    let new_proof = mail.take(email).unwrap();
    let start =
        json!({"action":"register","email":email,"handoff":alex.handoff,"confirmation":new_proof});
    let (_, response) = Device::register(clients.post(0, start, 200), true);
    sqlx::query("UPDATE fedis.users SET mail_until=clock_timestamp()")
        .execute(&mut admin)
        .await
        .unwrap();
    clients.finish(0, &response, 403);
    sqlx::query("UPDATE fedis.users SET handoff_expires_at=clock_timestamp()")
        .execute(&mut admin)
        .await
        .unwrap();
    clients.post(0, request, 204);
    assert!(mail.take(email).is_none());
    let alex = reissue(&mut operator, alex.user_id).await.unwrap();
    clients.post(
        0,
        json!({"action":"mail","email":email,"handoff":alex.handoff}),
        204,
    );
    let start = json!({"action":"register","email":email,"handoff":alex.handoff,"confirmation":mail.take(email).unwrap()});
    let (_, unverified) = Device::register(clients.post(0, start, 200), false);
    clients.finish(0, &unverified, 403);
    clients.post(
        0,
        json!({"action":"mail","email":email,"handoff":alex.handoff}),
        204,
    );
    let start = json!({"action":"register","email":email,"handoff":alex.handoff,"confirmation":mail.take(email).unwrap()});
    let (mut owner, response) = Device::register(clients.post(0, start.clone(), 200), true);
    clients.finish(1, &response, 403);
    clients.finish(0, &response, 204);
    assert!(
        clients
            .send(json!([0, null, null, null]), 200)
            .1
            .contains("Signed out")
    );
    clients.post(0, start, 403);
    assert!(reissue(&mut operator, alex.user_id).await.is_err());
    clients.post(0, json!({"action":"inbox"}), 403);
    for (origin, rp, verified) in [
        ("https://other.fedis.test", "fedis.test", true),
        (ORIGIN, "test", true),
        (ORIGIN, "fedis.test", false),
    ] {
        let invalid = owner.assertion(&mut clients, 0, origin, rp, verified);
        clients.finish(0, &invalid, 403);
    }
    let assertion = owner.assertion(&mut clients, 0, ORIGIN, "fedis.test", true);
    clients.post(1, json!({"action":"login"}), 200);
    clients.finish(1, &assertion, 403);
    sqlx::query("UPDATE fedis.passkey_challenges SET expires_at=clock_timestamp()")
        .execute(&mut admin)
        .await
        .unwrap();
    clients.finish(0, &assertion, 403);
    owner.login(&mut clients, 0);
    if keys {
        return key_checks(&mut clients, email, &mut owner, &mut admin).await;
    }
    password_checks(port, &mut clients, &mut admin, email).await;
    let add = json!({"action":"register","email":email});
    let (_, extra) = Device::register(clients.post(0, add.clone(), 200), true);
    clients.finish(0, &extra, 204);
    clients.post(0, add, 429);
    let jo = provision(&mut operator, "jo@fedis.test", "jo")
        .await
        .unwrap();
    clients.post(
        1,
        json!({"action":"mail","email":"jo@fedis.test","handoff":jo.handoff}),
        204,
    );
    let start = json!({
        "action":"register", "email":"jo@fedis.test",
        "handoff":jo.handoff, "confirmation":mail.take("jo@fedis.test").unwrap()
    });
    let (mut member, response) = Device::register(clients.post(1, start.clone(), 200), true);
    clients.post(1, start, 403);
    clients.finish(1, &response, 204);
    member.login(&mut clients, 1);
    let add_member_key = json!({"action":"register","email":"jo@fedis.test"});
    let (_, expired) = Device::register(clients.post(1, add_member_key.clone(), 200), true);
    sqlx::query("UPDATE fedis.browser_sessions SET authenticated_at=clock_timestamp()-interval '5 minutes' WHERE user_id=$1")
        .bind(jo.user_id).execute(&mut admin).await.unwrap();
    clients.finish(1, &expired, 403);
    clients.post(1, add_member_key, 403);
    member.login(&mut clients, 1);
    let swapped = owner.assertion(&mut clients, 1, ORIGIN, "fedis.test", true);
    clients.finish(1, &swapped, 403);
    let invite = json!({"action":"invite","profile":profile,"recipient":jo.user_id.to_string(),"role":"editor"});
    clients.post(1, invite.clone(), 403);
    sqlx::query("UPDATE fedis.browser_sessions SET authenticated_at=clock_timestamp()-interval '5 minutes' WHERE user_id=$1").bind(alex.user_id).execute(&mut admin).await.unwrap();
    clients.post(
        0,
        json!({"action":"stage","password":"fresh proof required"}),
        403,
    );
    clients.post(0, json!({"action":"enroll"}), 403);
    clients.post(0, invite.clone(), 403);
    clients.post(0, json!({"action":"codes"}), 403);
    owner.login(&mut clients, 0);
    let issued = clients.post(0, invite, 200);
    let inbox = clients.post(1, json!({"action":"inbox"}), 200);
    assert_eq!(inbox[0]["id"], issued["id"]);
    let more = clients.post(1, json!({"action":"inbox","after":issued["id"]}), 200);
    assert_eq!(more, json!([]));
    let accept = json!({"action":"accept","invitation":issued["id"]});
    clients.post(0, accept.clone(), 403);
    let joined = clients.post(1, accept.clone(), 200);
    clients.post(1, accept, 403);
    let change = json!({"action":"change","profile":profile,"membership":joined["membership"],"operation":"manager"});
    clients.post(1, change.clone(), 403);
    clients.post(0, change, 200);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.owner_proofs")
            .fetch_one(&mut admin)
            .await
            .unwrap(),
        0
    );
    recovery_checks(port, &mut clients, &mail, &mut admin).await;
    // Thirteen attempts from this proxy so far. Distinct logins share its limit.
    for i in 13..=30 {
        clients.post(
            1,
            json!({"action":"verify","email":format!("other{i}@fedis.test"),"password":"short"}),
            if i < 30 { 403 } else { 429 },
        );
    }
}

async fn password_checks(port: u16, clients: &mut Browsers, admin: &mut PgConnection, email: &str) {
    let stage = json!({"action":"stage","password":"a café by the sea "});
    clients.post(1, stage.clone(), 403);
    clients.post(0, stage, 204);
    let verify = json!({"action":"verify","email":email.to_uppercase(),"password":"a cafe\u{301} by the sea "});
    let failure = clients.post(1, verify.clone(), 403);
    assert_eq!(failure, Value::Null);
    clients.post(1, json!({"action":"enroll"}), 403);
    let response = clients.post(0, json!({"action":"enroll"}), 200);
    let seed = totp_rs::Secret::Encoded(response["secret"].as_str().unwrap().into())
        .to_bytes()
        .unwrap();
    let app = totp_rs::TOTP::new(totp_rs::Algorithm::SHA1, 6, 0, 30, seed).unwrap();
    clients.post(0, json!({"action":"confirm","code":"invalid"}), 422);
    sqlx::query("UPDATE fedis.browser_sessions SET authenticated_at=now()-interval '5 minutes' WHERE user_id IS NOT NULL").execute(&mut *admin).await.unwrap();
    clients.post(0, json!({"action":"enroll"}), 403);
    clients.post(
        0,
        json!({"action":"confirm","code":current_code(&app)}),
        403,
    );
    sqlx::query(
        "UPDATE fedis.browser_sessions SET authenticated_at=now() WHERE user_id IS NOT NULL",
    )
    .execute(&mut *admin)
    .await
    .unwrap();
    let proof = current_code(&app);
    clients.post(0, json!({"action":"confirm","code":proof}), 204);
    sqlx::query("INSERT INTO fedis.users(email,state,active_password) SELECT 'off@fedis.test','disabled',active_password FROM fedis.users WHERE email=$1").bind(email).execute(&mut *admin).await.unwrap();
    for target in ["missing@fedis.test", "off@fedis.test"] {
        let mut attempt = verify.clone();
        attempt["email"] = json!(target);
        assert_eq!(clients.post(1, attempt, 403), failure);
    }
    let mut wrong = verify.clone();
    wrong["password"] = json!("a café by the sea");
    assert_eq!(clients.post(1, wrong, 403), failure);
    clients.post(1, verify.clone(), 202);
    clients.post(1, json!({"action":"codes"}), 403);
    assert!(
        clients
            .send(json!([1, null, null, null]), 200)
            .1
            .contains("Signed out")
    );
    clients.post(1, json!({"action":"inbox"}), 403);
    assert!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM fedis.browser_sessions WHERE pending_user=(SELECT id FROM fedis.users WHERE email=$1) AND pending_until BETWEEN now() AND now()+interval '5 minutes' AND user_id IS NULL)").bind(email).fetch_one(&mut *admin).await.unwrap());
    clients.post(1, json!({"action":"complete","code":proof}), 403);
    sqlx::query(
        "UPDATE fedis.browser_sessions SET pending_until=now() WHERE pending_user IS NOT NULL",
    )
    .execute(&mut *admin)
    .await
    .unwrap();
    // Simulate a later authenticator period without waiting for the clock.
    sqlx::query("UPDATE fedis.users SET totp_step=totp_step-1 WHERE email=$1")
        .bind(email)
        .execute(&mut *admin)
        .await
        .unwrap();
    clients.post(
        1,
        json!({"action":"complete","code":current_code(&app)}),
        403,
    );
    let mut left = Browsers::start(port);
    let mut right = Browsers::start(port);
    for browser in [&mut left, &mut right] {
        browser.post(0, verify.clone(), 202);
    }
    let code = current_code(&app);
    let barrier = std::sync::Barrier::new(2);
    let race = |browser: &mut Browsers| {
        let before = browser.token(0);
        barrier.wait();
        let (status, set, _, _) = browser
            .request(json!([0,null,{"action":"complete","code":code},ORIGIN,"/totp",before]));
        assert_eq!(set.is_some(), status == 204);
        assert_eq!(browser.token(0) != before, status == 204);
        status
    };
    let mut statuses = std::thread::scope(|scope| {
        let a = scope.spawn(|| race(&mut left));
        [race(&mut right), a.join().unwrap()]
    });
    statuses.sort();
    assert_eq!(statuses, [204, 403]);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM fedis.browser_sessions WHERE method='password_totp' AND pending_user IS NULL").fetch_one(&mut *admin).await.unwrap(),1);
    sqlx::query("UPDATE fedis.users SET active_password=NULL WHERE email=$1")
        .bind(email)
        .execute(&mut *admin)
        .await
        .unwrap();
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM fedis.browser_sessions WHERE pending_user IS NOT NULL)"
        )
        .fetch_one(&mut *admin)
        .await
        .unwrap()
    );
    for _ in 0..2 {
        clients.post(
            1,
            json!({"action":"verify","email":email,"password":"short"}),
            403,
        );
    }
    clients.post(1, verify, 429);
}

fn current_code(app: &totp_rs::TOTP) -> String {
    loop {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        if now % 30 < 27 {
            return app.generate(now);
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

fn touch(device: &mut Device, mut options: Value) -> Value {
    let pk = &mut options["publicKey"];
    assert_eq!(pk["userVerification"], "preferred");
    pk["userVerification"] = json!("discouraged");
    json!(
        device
            .token
            .do_authentication(
                ORIGIN.parse().unwrap(),
                serde_json::from_value(options).unwrap()
            )
            .unwrap()
    )
}

fn touch_key(owner: &Device, mut options: Value) -> (Device, Value) {
    // Chromium refuses to protect a key by a verification that is only preferred.
    assert_eq!(
        options["publicKey"]["extensions"],
        json!({"uvm":true,"credProps":true})
    );
    let selection = &mut options["publicKey"]["authenticatorSelection"];
    assert_eq!(selection["userVerification"], "preferred");
    selection["userVerification"] = json!("discouraged");
    let mut token = SoftPasskey::new(false);
    let reg = json!(
        token
            .do_registration(
                ORIGIN.parse().unwrap(),
                serde_json::from_value(options).unwrap()
            )
            .unwrap()
    );
    let device = Device {
        token,
        handle: owner.handle.clone(),
        id: reg["rawId"].clone(),
    };
    (device, reg)
}

async fn key_checks(
    clients: &mut Browsers,
    email: &str,
    owner: &mut Device,
    admin: &mut PgConnection,
) {
    let password = "a café by the sea ";
    let stage = json!({"action":"stage","password":password});
    let verify = json!({"action":"verify","email":email,"password":password});
    let enroll = json!({"action":"register_key"});
    let login = json!({"action":"use_key"});
    clients.post(0, enroll.clone(), 403);
    clients.post(0, stage, 204);
    clients.post(1, enroll.clone(), 403);
    let (mut device, reg) = touch_key(owner, clients.post(0, enroll, 200));
    let proof = clients.post(0, json!({"action":"finish","credential":reg}), 200);
    clients.post(1, verify.clone(), 403);
    clients.finish(0, &touch(&mut device, proof), 204);
    clients.post(1, login.clone(), 403);
    let assertion = device.assertion(clients, 1, ORIGIN, "fedis.test", false);
    clients.finish(1, &assertion, 403);
    clients.post(1, verify.clone(), 202);
    clients.post(1, json!({"action":"codes"}), 403);
    let mut options = clients.post(1, login.clone(), 200);
    assert_eq!(options["publicKey"]["allowCredentials"][0]["id"], device.id);
    options["publicKey"]["allowCredentials"][0]["id"] = owner.id.clone();
    clients.finish(1, &touch(owner, options), 403);
    let expired = touch(&mut device, clients.post(1, login.clone(), 200));
    sqlx::query(
        "UPDATE fedis.browser_sessions SET pending_until=now() WHERE pending_user IS NOT NULL",
    )
    .execute(&mut *admin)
    .await
    .unwrap();
    clients.finish(1, &expired, 403);
    clients.post(1, verify.clone(), 202);
    clients.post(1, json!({"action":"codes"}), 403);
    let stale = touch(&mut device, clients.post(1, login.clone(), 200));
    clients.post(1, verify, 202);
    clients.finish(1, &stale, 403);
    let before = clients.token(1);
    let assertion = touch(&mut device, clients.post(1, login, 200));
    clients.finish(0, &assertion, 403);
    clients.finish(1, &assertion, 204);
    assert_ne!(before, clients.token(1));
    clients.finish(1, &assertion, 403);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM fedis.browser_sessions WHERE method='password_key' AND pending_user IS NULL").fetch_one(admin).await.unwrap(),1);
}

async fn recovery_checks(
    port: u16,
    signed: &mut Browsers,
    mail: &LocalMail,
    admin: &mut PgConnection,
) {
    let email = "jo@fedis.test";
    let mut left = Browsers::start(port);
    let mut right = Browsers::start(port);
    let issue = json!({"action":"codes"});
    signed.post(0, json!({"action":"codes","email":email}), 403);
    let owner = signed.post(0, issue.clone(), 200);
    let old = signed.post(1, issue.clone(), 200);
    let new = signed.post(1, issue, 200);
    let codes = new["codes"].as_array().unwrap();
    assert_eq!(codes.len(), 10);
    let send = |browser: &mut Browsers| {
        browser.post(0, json!({"action":"link","email":email}), 204);
        mail.take(email).unwrap()
    };
    let pair =
        |link: &str, code: &Value| json!({"action":"redeem","email":email,"link":link,"code":code});
    let expired = send(&mut left);
    sqlx::query("UPDATE fedis.users SET recovery_deadline=clock_timestamp() WHERE email=$1")
        .bind(email)
        .execute(&mut *admin)
        .await
        .unwrap();
    left.post(0, pair(&expired, &codes[0]), 403);
    let replaced = send(&mut left);
    let link = send(&mut left);
    left.post(0, pair(&replaced, &codes[0]), 403);
    left.post(0, pair(&link, &old["codes"][0]), 403);
    left.post(0, pair(&link, &owner["codes"][0]), 403);
    let request = pair(&link, &codes[0]);
    signed.post(0, request.clone(), 403);
    let barrier = std::sync::Barrier::new(2);
    let race = |browser: &mut Browsers| {
        let before = browser.token(0);
        barrier.wait();
        let (status, set, _, _) =
            browser.request(json!([0, null, request, ORIGIN, "/recovery", before]));
        assert_eq!(set.is_some(), status == 204);
        assert_eq!(browser.token(0) != before, status == 204);
        browser.post(0, json!({"action":"inbox"}), 403);
        status
    };
    let mut statuses = std::thread::scope(|scope| {
        let a = scope.spawn(|| race(&mut left));
        [race(&mut right), a.join().unwrap()]
    });
    statuses.sort();
    assert_eq!(statuses, [204, 403]);
    assert!(sqlx::query_scalar::<_,bool>("SELECT count(*)=1 FROM fedis.recovery_interactions r
        JOIN fedis.users u ON u.id=r.person JOIN fedis.browser_sessions s ON s.digest=r.session_digest
        WHERE u.email=$1 AND fedis.recovery_context(s.digest)=u.id AND s.user_id IS NULL AND cardinality(u.recovery_codes)=9
        AND r.expires_at BETWEEN now() AND now()+interval '5 minutes'")
        .bind(email).fetch_one(&mut *admin).await.unwrap());
    left.post(0, pair(&link, &codes[1]), 403);
    let next = send(&mut left);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.recovery_interactions")
            .fetch_one(&mut *admin)
            .await
            .unwrap(),
        0
    );
    left.post(0, pair(&next, &codes[0]), 403);
    left.post(0, pair(&next, &codes[1]), 204);
    left.post(0, pair(&next, &codes[1]), 429);
    sqlx::query("UPDATE fedis.recovery_interactions SET expires_at=now()")
        .execute(&mut *admin)
        .await
        .unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT fedis.recovery_context(session_digest) IS NULL FROM fedis.recovery_interactions"
        )
        .fetch_one(&mut *admin)
        .await
        .unwrap()
    );
    signed.post(1, json!({"action":"inbox"}), 200);
}
