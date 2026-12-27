use super::*;
use fedis::LocalMail;
use std::time::Instant;
use webauthn_authenticator_rs::{WebauthnAuthenticator, softpasskey::SoftPasskey};

const BLOCKS: &str = "/api/v1/admin/email_domain_blocks";
const READ: &str = "admin:read:email_domain_blocks";
const WRITE: &str = "admin:write:email_domain_blocks";
const MANAGE: &[(&str, &str)] = &[("manage_instance", "instance")];

impl Fixture {
    async fn block_domain(&self, bearer: &str, domain: &str) -> Value {
        let body = json!({"domain":domain}).to_string();
        let answer = self.api("POST", BLOCKS, bearer, &body).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        answer.body
    }

    async fn signup_guest(&self) -> String {
        self.send("GET", "/session", &[], "").await.cookies[0]
            .split_once(';')
            .unwrap()
            .0
            .to_owned()
    }

    async fn signup(&self, session: &str, body: Value) -> Answer {
        let cookie = format!("Cookie: {session}");
        let secret = session.split_once('=').unwrap().1;
        let csrf = hex::encode(digest(&format!("csrf:{secret}")));
        self.send(
            "POST",
            "/passkeys",
            &[ORIGIN, JSON, &cookie, &format!("X-CSRF-Token: {csrf}")],
            &body.to_string(),
        )
        .await
    }

    async fn signup_credential(
        &self,
        session: &str,
        email: &str,
        username: &str,
        proof: &str,
    ) -> Value {
        let answer = self
            .signup(
                session,
                json!({"action":"signup_register", "email":email,
            "username":username,"confirmation":proof}),
            )
            .await;
        assert_eq!(answer.status, 200);
        let mut options = answer.body;
        // The soft authenticator verifies the user and creates a credential.
        // It lacks discovery, so this test stores the returned credential itself.
        options["publicKey"]["authenticatorSelection"]["residentKey"] = json!("discouraged");
        options["publicKey"]["authenticatorSelection"]["requireResidentKey"] = json!(false);
        let mut device = SoftPasskey::new(true);
        let credential = device
            .do_registration(
                "https://one.test".parse().unwrap(),
                serde_json::from_value(options).unwrap(),
            )
            .unwrap();
        json!({"action":"finish","credential":credential})
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn public_signup_alerts() {
    let mut f = fixture().await;
    let [alex, _, team, jo] = f.members;
    f.appoint(Some(team), super::staff::ADMIN).await;
    let other: i64 =
        sqlx::query_scalar("SELECT user_id FROM fedis.account_memberships WHERE id=$1")
            .bind(jo)
            .fetch_one(&mut f.admin)
            .await
            .unwrap();
    let (_, ordinary) = f.seat("X-Agent: 2", other).await;
    let ordinary = f.open(&ordinary, jo).await;
    let web = f.remember().await;
    let owner = f.open(&web, team).await;
    let other_profile = f.open(&web, alex).await;
    let mail = LocalMail::default();
    f.port = f.start_with_mail(mail.clone()).await;
    let pool = PgPool::connect_with(f.cluster.primary().username("fedis_runtime"))
        .await
        .unwrap();
    let (stop, shutdown) = tokio::sync::watch::channel(false);
    let worker = tokio::spawn(fedis::run_worker(pool, "one.test".into(), shutdown));
    f.run("UPDATE fedis.instance SET public_signup=true WHERE singleton")
        .await;

    let v1 = "/api/v1/notifications?types[]=admin.sign_up";
    let v2 = "/api/v2/notifications?types[]=admin.sign_up";
    for (name, email) in [("one", "one@signup.test"), ("two", "two@signup.test")] {
        let session = f.signup_guest().await;
        let answer = f
            .signup(&session, json!({"action":"signup_mail","email":email}))
            .await;
        assert_eq!(answer.status, 204);
        assert_eq!(
            f.api("GET", v1, &owner, "")
                .await
                .body
                .as_array()
                .unwrap()
                .len(),
            if name == "one" { 0 } else { 1 }
        );
        let proof = mail.take(&format!("signup:{email}")).unwrap();
        let finish = f.signup_credential(&session, email, name, &proof).await;
        assert_eq!(f.signup(&session, finish.clone()).await.status, 204);
        assert_eq!(f.signup(&session, finish).await.status, 403);
        let expected = if name == "one" { 1 } else { 2 };
        tokio::time::timeout(LIMIT, async {
            loop {
                if f.count("SELECT count(*) FROM fedis.notifications WHERE kind='admin.sign_up'")
                    .await
                    == expected
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
    }
    for bearer in [&ordinary, &other_profile] {
        let answer = f.api("GET", v1, bearer, "").await;
        assert_eq!((answer.status, answer.body), (200, json!([])));
        let answer = f.api("GET", v2, bearer, "").await;
        assert_eq!(
            (answer.status, &answer.body["notification_groups"]),
            (200, &json!([]))
        );
    }
    let entries = f.api("GET", v1, &owner, "").await.body;
    let grouped = f
        .api(
            "GET",
            &format!("{v2}&supported_types[]=mention&expand_accounts=partial_avatars"),
            &owner,
            "",
        )
        .await
        .body;
    let group = &grouped["notification_groups"][0];
    assert_eq!(group["notifications_count"], 2);
    assert_eq!(entries[0]["account"]["username"], "two");
    assert_eq!(entries[1]["account"]["username"], "one");
    assert_eq!(entries[0]["group_key"], group["group_key"]);
    assert_eq!(entries[1]["group_key"], group["group_key"]);
    assert!(
        group["group_key"]
            .as_str()
            .unwrap()
            .starts_with("admin.sign_up-")
    );
    assert_eq!(group["fallback"]["title"], "@two and one other signed up");
    assert_eq!(grouped["accounts"][0]["id"], entries[0]["account"]["id"]);
    assert_eq!(
        grouped["partial_accounts"][0]["id"],
        entries[1]["account"]["id"]
    );
    for (version, count) in [(1, 2), (2, 1)] {
        let path = format!("/api/v{version}/notifications/unread_count?types[]=admin.sign_up");
        assert_eq!(f.api("GET", &path, &owner, "").await.body["count"], count);
        assert_eq!(f.api("GET", &path, &ordinary, "").await.body["count"], 0);
    }
    let id = group["group_key"].as_str().unwrap();
    let detail = format!("/api/v2/notifications/{id}");
    assert_eq!(
        f.api("GET", &detail, &owner, "").await.body["notification_groups"][0]["notifications_count"],
        2
    );
    assert_eq!(f.api("GET", &detail, &ordinary, "").await.status, 404);
    let accounts = f
        .api("GET", &format!("{detail}/accounts"), &owner, "")
        .await
        .body;
    assert_eq!(
        accounts,
        json!([entries[0]["account"], entries[1]["account"]])
    );
    f.appoint(None, &[]).await;
    assert_eq!(f.api("GET", v1, &owner, "").await.body, json!([]));
    stop.send(true).unwrap();
    worker.await.unwrap().unwrap();
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn email_domain_api_requires_a_live_instance_grant() {
    let mut f = fixture().await;
    let [_, band, ..] = f.members;
    let staff = f.settings_desk("manage email domains", MANAGE).await;
    assert_eq!(f.send("GET", BLOCKS, &[], "").await.status, 401);
    let empty = f.api("GET", BLOCKS, &staff, "").await;
    assert_eq!(
        (empty.status, empty.body, empty.link),
        (200, json!([]), None)
    );

    let app = f
        .send(
            "POST",
            "/api/v1/apps",
            &[JSON],
            &json!({"client_name":"Domain rules",
        "redirect_uris":"https://a.test/","scopes":format!("{READ} {WRITE}")})
            .to_string(),
        )
        .await;
    assert_eq!(app.status, 200);
    let id: i64 = app.body["id"].as_str().unwrap().parse().unwrap();
    let reader = "5".repeat(64);
    let writer = "6".repeat(64);
    for (bearer, scope) in [(&reader, READ), (&writer, WRITE)] {
        sqlx::query("INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
            VALUES ($1,$1,$2,$3,0,'https://a.test/',ARRAY[$4::text])")
            .bind(digest(bearer)).bind(band).bind(id).bind(scope).execute(&mut f.admin).await.unwrap();
    }
    assert_eq!(
        f.api("POST", BLOCKS, &reader, r#"{"domain":"blocked.test"}"#)
            .await
            .status,
        403
    );
    assert_eq!(f.api("GET", BLOCKS, &writer, "").await.status, 403);

    let first = f.block_domain(&writer, "BÜCHER.test.").await;
    let first_id = first["id"].as_str().unwrap();
    let created = first["created_at"].as_str().unwrap();
    assert_eq!(created.len(), 24);
    assert!(created.ends_with('Z'));
    assert_eq!(
        first,
        json!({"id":first_id,"domain":"xn--bcher-kva.test","created_at":created,
        "history":[],"allow_with_approval":false})
    );
    let item = format!("{BLOCKS}/{first_id}");
    assert_eq!(f.api("GET", &item, &reader, "").await.body, first);
    assert_eq!(f.api("GET", &item, &writer, "").await.status, 403);
    assert_eq!(f.api("DELETE", &item, &reader, "").await.status, 403);
    assert_eq!(f.api("PATCH", &item, &writer, "{}").await.status, 405);

    for body in [
        r#"{"domain":"XN--BCHER-KVA.TEST"}"#,
        r#"{"domain":"approval.test","allow_with_approval":true}"#,
        r#"{"domain":"approval.test","allow_with_approval":null}"#,
        r#"{"domain":"person@one.test"}"#,
        r#"{"domain":"127.0.0.1"}"#,
    ] {
        assert_eq!(f.api("POST", BLOCKS, &staff, body).await.status, 422);
    }
    let authorization = format!("Authorization: Bearer {staff}");
    let form = [
        "Content-Type: application/x-www-form-urlencoded",
        &authorization,
    ];
    assert_eq!(
        f.send(
            "POST",
            BLOCKS,
            &form,
            "domain=refuse.test&allow_with_approval=true"
        )
        .await
        .status,
        422
    );
    let second = f
        .send(
            "POST",
            BLOCKS,
            &form,
            "domain=CHILD.B%C3%BCcher.test&allow_with_approval=0",
        )
        .await;
    assert_eq!(second.status, 200);
    assert_eq!(second.body["domain"], "child.xn--bcher-kva.test");
    let second_id = second.body["id"].as_str().unwrap();
    let page = f
        .api("GET", &format!("{BLOCKS}?limit=1"), &reader, "")
        .await;
    assert_eq!(page.body, json!([second.body]));
    let link = page.link.unwrap();
    assert!(link.contains(&format!(
        r#"{BLOCKS}?limit=1&max_id={second_id}>; rel="next""#
    )));
    assert!(link.contains(&format!(
        r#"{BLOCKS}?limit=1&min_id={second_id}>; rel="prev""#
    )));
    for (query, expected) in [
        (format!("max_id={second_id}"), json!([first])),
        (format!("since_id={first_id}"), json!([second.body])),
        (
            format!("min_id={first_id}&since_id={second_id}"),
            json!([second.body]),
        ),
    ] {
        let page = f
            .api("GET", &format!("{BLOCKS}?{query}"), &reader, "")
            .await;
        assert_eq!((page.status, page.body), (200, expected));
    }

    let removed = f.api("DELETE", &item, &writer, "").await;
    assert_eq!((removed.status, removed.body), (200, json!({})));
    assert_eq!(f.api("GET", &item, &reader, "").await.status, 404);
    assert_eq!(f.api("DELETE", &item, &writer, "").await.status, 404);
    assert_eq!(
        f.api("GET", BLOCKS, &reader, "").await.body,
        json!([second.body])
    );

    let changes: Vec<(String, String)> = sqlx::query_as(
        "SELECT old_state::text,new_state::text
        FROM fedis.audit_events WHERE action='manage_email_domain_block' ORDER BY id",
    )
    .fetch_all(&mut f.admin)
    .await
    .unwrap();
    let changes: Vec<(Value, Value)> = changes
        .into_iter()
        .map(|(old, new)| {
            (
                serde_json::from_str(&old).unwrap(),
                serde_json::from_str(&new).unwrap(),
            )
        })
        .collect();
    let details = json!({"id":first_id,"domain":"xn--bcher-kva.test"});
    let child = json!({"id":second_id,"domain":"child.xn--bcher-kva.test"});
    assert_eq!(
        changes,
        [
            (json!({}), details.clone()),
            (json!({}), child),
            (details, json!({}))
        ]
    );
    assert_eq!(
        f.count("SELECT count(*) FROM fedis.audit_events WHERE action='read_email_domain_block'")
            .await,
        1
    );
    assert_eq!(
        f.count("SELECT count(*) FROM fedis.audit_events WHERE action='list_email_domain_blocks'")
            .await,
        6
    );
    let before = f
        .count("SELECT count(*) FROM fedis.audit_events WHERE action LIKE '%email_domain_block%'")
        .await;

    // Hold the tokens constant to exercise the live check independently of revocation.
    f.run(
        "UPDATE fedis.staff_permissions SET action='manage_domain',target='blocked.test'
        WHERE action='manage_instance' AND target='instance'",
    )
    .await;
    let second = format!("{BLOCKS}/{second_id}");
    for (method, path, bearer, body) in [
        ("GET", BLOCKS, &reader, ""),
        ("GET", &second, &reader, ""),
        ("POST", BLOCKS, &writer, r#"{"domain":"blocked.test"}"#),
        ("DELETE", &second, &writer, ""),
    ] {
        assert_eq!(f.api(method, path, bearer, body).await.status, 403);
    }
    assert_eq!(
        f.count("SELECT count(*) FROM fedis.audit_events WHERE action LIKE '%email_domain_block%'")
            .await,
        before
    );
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn email_domains_gate_public_signup_mail_and_activation() {
    let mut f = fixture().await;
    let staff = f.settings_desk("signup domains", MANAGE).await;
    let mail = LocalMail::default();
    f.port = f.start_with_mail(mail.clone()).await;
    let web = f.remember().await;
    let client = f.open(&web, f.members[0]).await;
    f.run("UPDATE fedis.instance SET public_signup=true WHERE singleton")
        .await;
    for domain in ["Blocked.test", "BÜCHER.test"] {
        f.block_domain(&staff, domain).await;
    }

    let mut elapsed = Vec::new();
    for (typed, canonical) in [
        ("new@BLOCKED.TEST", "new@blocked.test"),
        ("new@deep.Sub.Blocked.test", "new@deep.sub.blocked.test"),
        ("new@BÜCHER.test", "new@xn--bcher-kva.test"),
        ("new@sub.XN--BCHER-KVA.test", "new@sub.xn--bcher-kva.test"),
        ("alex@one.test", "alex@one.test"),
    ] {
        let guest = f.signup_guest().await;
        let start = Instant::now();
        let answer = f
            .signup(&guest, json!({"action":"signup_mail","email":typed}))
            .await;
        elapsed.push(start.elapsed());
        assert_eq!(
            (answer.status, answer.body, answer.cookies.len()),
            (204, Value::Null, 0)
        );
        assert!(mail.take(&format!("signup:{canonical}")).is_none());
    }
    assert_eq!(
        f.count("SELECT count(*) FROM fedis.signup_requests").await,
        0
    );

    let mut credentials = Vec::new();
    for (typed, canonical, username) in [
        ("NEW@notblocked.test", "new@notblocked.test", "accepted"),
        ("New@BÜCHER.テスト", "new@xn--bcher-kva.xn--zckzah", "idn"),
        ("late@sub.テスト", "late@sub.xn--zckzah", "late"),
    ] {
        let guest = f.signup_guest().await;
        let start = Instant::now();
        let answer = f
            .signup(&guest, json!({"action":"signup_mail","email":typed}))
            .await;
        elapsed.push(start.elapsed());
        assert_eq!(
            (answer.status, answer.body, answer.cookies.len()),
            (204, Value::Null, 0)
        );
        let proof = mail
            .take(&format!("signup:{canonical}"))
            .expect("confirmation mail");
        let finish = f
            .signup_credential(&guest, canonical, username, &proof)
            .await;
        credentials.push((guest, finish));
    }
    let shortest = *elapsed.iter().min().unwrap();
    let longest = *elapsed.iter().max().unwrap();
    assert!(
        shortest >= Duration::from_millis(150) && longest - shortest < Duration::from_millis(100),
        "signup mail responses ranged from {shortest:?} to {longest:?}"
    );
    eprintln!("Signup mail responses ranged from {shortest:?} to {longest:?}");

    let (guest, finish) = credentials.pop().unwrap();
    for (session, credential) in credentials {
        assert_eq!(f.signup(&session, credential).await.status, 204);
    }

    // Queue a separate mail before the change, leaving delivery to the worker.
    f.run("INSERT INTO fedis.browser_sessions(digest,idle_until,ends_at)
        VALUES(sha256('mail guest'),now()+interval '1 minute',now()+interval '1 hour');
        SELECT fedis.request_signup(sha256('mail guest'),'mail@queued.xn--zckzah',sha256('confirmation'));
        SELECT fedis.queue_signup('mail@queued.xn--zckzah','signup',sha256('confirmation'),sha256('mail guest'),decode(repeat('00',64),'hex'));").await;
    let late_block = f.block_domain(&staff, "テスト").await;
    assert_eq!(late_block["domain"], "xn--zckzah");
    let denied = f.signup(&guest, finish.clone()).await;
    assert_eq!((denied.status, denied.body), (403, Value::Null));
    assert_eq!(f.signup(&guest, finish).await.status, 403);
    assert!(
        f.check("SELECT NOT EXISTS(SELECT FROM fedis.accounts WHERE username='late')")
            .await
    );
    let mut worker = f.runtime().await;
    let (job, lease): (i64, i64) =
        sqlx::query_as("SELECT job_id,generation FROM fedis.claim_jobs('mail',1)")
            .fetch_one(&mut worker)
            .await
            .unwrap();
    let delivery: i64 =
        sqlx::query_scalar("SELECT count(*) FROM fedis.prepare_outgoing_mail($1,$2)")
            .bind(job)
            .bind(lease)
            .fetch_one(&mut worker)
            .await
            .unwrap();
    assert_eq!(delivery, 0);
    assert_eq!(f.count("SELECT count(*) FROM fedis.signup_outbox").await, 0);
    assert_eq!(f.count("SELECT count(*) FROM fedis.users WHERE state='active' AND email IN ('new@notblocked.test','new@xn--bcher-kva.xn--zckzah')").await, 2);

    // Existing sessions and the operator's separate provisioning path still work.
    f.block_domain(&staff, "one.test").await;
    assert_eq!(f.identity(&client).await.body["acct"], "alex");
    f.run("CREATE ROLE signup_operator LOGIN IN ROLE fedis_operator")
        .await;
    let mut operator = connect(&f.cluster.primary().username("signup_operator"))
        .await
        .unwrap();
    let provisioned =
        fedis::database::accounts::provision(&mut operator, "operator@one.test", "operator")
            .await
            .unwrap();
    let pending: bool = sqlx::query_scalar("SELECT state='pending' FROM fedis.users WHERE id=$1")
        .bind(provisioned.user_id)
        .fetch_one(&mut f.admin)
        .await
        .unwrap();
    assert!(pending);
    assert!(f.check("SELECT NOT EXISTS (SELECT FROM fedis.audit_events WHERE action LIKE '%email_domain_block%'
        AND (old_state::text LIKE '%@%' OR new_state::text LIKE '%@%'))").await);
}
