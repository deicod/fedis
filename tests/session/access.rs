//! A removed key no longer completes a login that began with it.
use super::*;

#[tokio::test]
#[ignore = "requires local Docker with postgres:19, Python 3 and openssl"]
async fn removed_keys() {
    run(Scenario::Removal).await
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19, Python 3 and openssl"]
async fn repeated_logins() {
    run(Scenario::Repeat).await
}

fn remove(clients: &mut Browsers, kind: &str, index: usize, status: u16) {
    let list = clients.post(0, json!({"action":"list"}), 200);
    let key = list[kind][index]["id"].clone();
    clients.post(0, json!({"action":"remove_key","key":key}), status);
}

fn add_touch_key(clients: &mut Browsers, owner: &Device, password: &str) -> Device {
    clients.post(0, json!({"action":"stage","password":password}), 204);
    let options = clients.post(0, json!({"action":"register_key"}), 200);
    let (mut key, reg) = touch_key(owner, options);
    let proof = clients.post(0, json!({"action":"finish","credential":reg}), 200);
    clients.finish(0, &touch(&mut key, proof), 204);
    key
}

// One login may present ten assertions a minute. This uses nine.
pub(super) async fn exercise(port: u16, mail: LocalMail, mut operator: PgConnection) {
    let mut clients = Browsers::start(port);
    let (_, owner) = replacement::enroll(&mut clients, &mail, &mut operator, 0, "jo").await;
    let email = "jo@fedis.test";
    remove(&mut clients, "passkeys", 0, 409);

    // A second passkey starts a login and is gone before it answers.
    let options = clients.post(0, json!({"action":"register","email":email}), 200);
    let (mut spare, reg) = Device::register(options, true);
    clients.finish(0, &reg, 204);
    let assertion = spare.assertion(&mut clients, 1, ORIGIN, "fedis.test", true);
    remove(&mut clients, "passkeys", 1, 204);
    clients.finish(1, &assertion, 403);

    // The password goes with its only security key, and so does the login that
    // already passed the password.
    let password = "a café by the sea ";
    let verify = json!({"action":"verify","email":email,"password":password});
    let use_key = json!({"action":"use_key"});
    let mut key = add_touch_key(&mut clients, &owner, password);
    clients.post(1, verify.clone(), 202);
    let assertion = touch(&mut key, clients.post(1, use_key.clone(), 200));
    remove(&mut clients, "security_keys", 0, 204);
    clients.finish(1, &assertion, 403);
    clients.post(1, use_key.clone(), 403);
    clients.post(1, verify.clone(), 403);

    // One of two keys. The other one still completes the same login.
    let mut key = add_touch_key(&mut clients, &owner, password);
    let mut other = add_touch_key(&mut clients, &owner, password);
    clients.post(1, verify.clone(), 202);
    let mut options = clients.post(1, use_key.clone(), 200);
    let allowed = options["publicKey"]["allowCredentials"]
        .as_array_mut()
        .unwrap();
    assert_eq!(allowed.len(), 2);
    allowed.retain(|c| c["id"] == key.id);
    let assertion = touch(&mut key, options);
    remove(&mut clients, "security_keys", 0, 204);
    clients.finish(1, &assertion, 403);
    let assertion = touch(&mut other, clients.post(1, use_key, 200));
    clients.finish(1, &assertion, 204);

    // Without a passkey the password and its key are the last way to sign in.
    remove(&mut clients, "passkeys", 0, 204);
    remove(&mut clients, "security_keys", 0, 409);
    clients.post(0, json!({"action":"remove_password"}), 409);
    let list = clients.post(0, json!({"action":"list"}), 200);
    assert_eq!(list["browsers"].as_array().unwrap().len(), 2);
    assert_eq!(
        (&list["passkeys"], &list["password"]),
        (&json!([]), &json!(true))
    );
}

/// A stale login is repeated in the same session, with a passkey or the password.
pub(super) async fn repeat(
    port: u16,
    mail: LocalMail,
    mut operator: PgConnection,
    mut admin: PgConnection,
) {
    let mut clients = Browsers::start(port);
    let (_, mut owner) = replacement::enroll(&mut clients, &mail, &mut operator, 0, "jo").await;
    let email = "jo@fedis.test";
    let password = "a café by the sea ";
    let mut key = add_touch_key(&mut clients, &owner, password);
    let list = json!({"action":"list"});
    let codes = json!({"action":"codes"});
    let confirmed = |clients: &mut Browsers| {
        let answer = clients.post(0, list.clone(), 200);
        assert_eq!(answer["email"], email);
        assert_eq!(answer["browsers"].as_array().unwrap().len(), 1);
        let seconds = answer["confirmed"]["seconds"].as_i64();
        assert!(seconds.is_none_or(|left| (1..=300).contains(&left)));
        answer["confirmed"]["passkey"].clone()
    };
    assert_eq!(confirmed(&mut clients), true);

    // Another person with the same password
    sqlx::query("INSERT INTO fedis.users(email,state,active_password) SELECT 'sam@fedis.test','active',active_password FROM fedis.users WHERE email=$1")
        .bind(email).execute(&mut admin).await.unwrap();
    sqlx::query("UPDATE fedis.browser_sessions SET authenticated_at=now()-interval '5 minutes' WHERE user_id IS NOT NULL")
        .execute(&mut admin).await.unwrap();
    assert_eq!(confirmed(&mut clients), Value::Null);
    let verify = |email, password| json!({"action":"verify","email":email,"password":password});
    clients.post(0, verify(email, "a café by the lake "), 403);
    clients.post(0, verify("sam@fedis.test", password), 403);
    clients.post(0, json!({"action":"use_key"}), 403);

    // The password alone renews nothing.
    clients.post(0, verify(email, password), 202);
    assert_eq!(confirmed(&mut clients), Value::Null);
    clients.post(0, codes.clone(), 403);
    let before = clients.token(0);
    let assertion = touch(&mut key, clients.post(0, json!({"action":"use_key"}), 200));
    clients.finish(0, &assertion, 204);
    assert_ne!(clients.token(0), before);
    assert_eq!(confirmed(&mut clients), false);
    let answer = clients.post(0, codes, 200);
    assert_eq!(answer["codes"].as_array().unwrap().len(), 10);

    // Only a passkey permits a new password. A refused one gets its own answer.
    let stage = |password| json!({"action":"stage","password":password});
    clients.post(0, stage(password), 403);
    owner.login(&mut clients, 0);
    assert_eq!(confirmed(&mut clients), true);
    for unfit in ["short", "correct horse battery staple"] {
        clients.post(0, stage(unfit), 422);
    }
    clients.post(0, stage(password), 204);
}
