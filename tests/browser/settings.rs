//! What an instance says about itself: who may change it, what visitors read
//! and what a change leaves behind.
use super::staff::{ADMIN, token};
use super::*;

const PAGE: &str = "/api/v1/admin/instance";
const RULES: &str = "/api/v1/admin/rules";
const SETTINGS: &[(&str, &str)] = &[("manage_instance", "instance")];
const EVENTS: &str = "SELECT count(*) FROM fedis.audit_events WHERE action LIKE 'manage_%'";

impl Fixture {
    /// A staff bearer of Alex for the profile band
    pub(super) async fn settings_desk(&mut self, name: &str, grants: &[(&str, &str)]) -> String {
        let [_, band, ..] = self.members;
        self.appoint(Some(band), grants).await;
        let desk = self.desk(name).await;
        token(&self.elevate(&desk, band).await).to_owned()
    }

    async fn guarded(
        &self,
        method: &str,
        path: &str,
        bearer: &str,
        guard: &str,
        body: &str,
    ) -> Answer {
        let authorization = format!("Authorization: Bearer {bearer}");
        self.send(method, path, &[&authorization, JSON, guard], body)
            .await
    }

    async fn public(&self, path: &str) -> Value {
        let answer = self.send("GET", path, &[], "").await;
        assert_eq!(answer.status, 200, "{path}");
        answer.body
    }

    pub(super) async fn count(&mut self, query: &'static str) -> i64 {
        sqlx::query_scalar(query)
            .fetch_one(&mut self.admin)
            .await
            .unwrap()
    }

    /// Another server for the same database, but with mail delivery
    pub(super) async fn start_with_mail(&self, mail: fedis::LocalMail) -> u16 {
        let pool = PgPool::connect_with(self.cluster.primary().username("fedis_runtime"))
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(fedis::serve_with_mail(
            listener,
            pool,
            "one.test".into(),
            mail,
            std::future::pending(),
        ));
        port
    }

    async fn event(&mut self) -> Value {
        let event: String = sqlx::query_scalar(
            "SELECT to_jsonb(e)::text FROM fedis.audit_events e ORDER BY id DESC LIMIT 1",
        )
        .fetch_one(&mut self.admin)
        .await
        .unwrap();
        serde_json::from_str(&event).unwrap()
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn visitors_read_what_staff_write() {
    let mut f = fixture().await;
    // An instance without any settings
    let v1 = f.public("/api/v1/instance").await;
    let v2 = f.public("/api/v2/instance").await;
    for (field, empty) in [
        ("title", json!("one.test")),
        ("short_description", json!("")),
        ("description", json!("")),
        ("email", json!("")),
        ("contact_account", Value::Null),
        ("languages", json!([])),
        ("rules", json!([])),
        ("registrations", json!(false)),
    ] {
        assert_eq!(v1[field], empty, "{field}");
    }
    assert_eq!(v2["title"], "one.test");
    assert_eq!(v2["description"], "");
    assert_eq!(v2["contact"], json!({"email":"","account":null}));
    assert_eq!((&v2["languages"], &v2["rules"]), (&json!([]), &json!([])));
    // A build without the web client has no pages about the instance.
    let client = std::path::Path::new("web/dist/index.html").exists();
    let page = |address: &str| client.then(|| format!("https://one.test/{address}"));
    let urls = &v2["configuration"]["urls"];
    assert_eq!(urls["about"], json!(page("about")));
    assert_eq!(urls["privacy_policy"], json!(page("about#privacy")));
    let nothing = json!({"updated_at":null,"content":""});
    for path in ["extended_description", "privacy_policy"] {
        assert_eq!(f.public(&format!("/api/v1/instance/{path}")).await, nothing);
    }
    assert_eq!(f.public("/api/v1/instance/rules").await, json!([]));
    assert_eq!(
        f.send("POST", "/api/v1/instance/rules", &[], "")
            .await
            .status,
        405
    );

    let bearer = f.settings_desk("first", SETTINGS).await;
    let page = f.api("GET", PAGE, &bearer, "").await;
    assert_eq!(page.status, 200);
    assert_eq!(
        page.body,
        json!({"title":"","description":"","extended_description":"","privacy_policy":"",
            "contact_email":"","contact_account":"","languages":[],"registrations":false,
            "revision":1,"updated_at":null,"updated_by":null,"mail_delivery":false})
    );

    // Markup stays text. Only the long texts become HTML, and there it is escaped.
    let markup = "<script>alert('1')</script> & <b>\"bold\"</b>";
    let long = format!(
        "{markup}\r\n\r\n \r\nSee https://one.test/a?b=1&c=2.\nSecond line, @alex\n\n\n[x](javascript:alert(1))"
    );
    let sent = json!({"title":format!("  {markup} "),"description":markup,"extended_description":long,
        "privacy_policy":markup,"contact_email":"help@one.test","contact_account":"@Team@ONE.test",
        "languages":["de","en-GB"]});
    let saved = f.api("PATCH", PAGE, &bearer, &sent.to_string()).await;
    assert_eq!(saved.status, 200);
    assert_eq!(saved.body["title"], markup);
    assert_eq!(saved.body["contact_account"], "team");
    assert_eq!(saved.body["revision"], 2);
    assert_eq!(saved.body["updated_by"]["acct"], "band");
    assert_eq!(f.api("GET", PAGE, &bearer, "").await.body, saved.body);

    let escaped =
        "&lt;script&gt;alert(&#39;1&#39;)&lt;/script&gt; &amp; &lt;b&gt;&quot;bold&quot;&lt;/b&gt;";
    let v1 = f.public("/api/v1/instance").await;
    let v2 = f.public("/api/v2/instance").await;
    assert_eq!(
        (&v1["title"], &v2["title"]),
        (&json!(markup), &json!(markup))
    );
    assert_eq!(v1["short_description"], markup);
    assert_eq!(v1["description"], format!("<p>{escaped}</p>"));
    assert_eq!(v2["description"], markup);
    assert_eq!(v1["email"], "help@one.test");
    assert_eq!(v2["contact"]["email"], "help@one.test");
    let id = v1["contact_account"]["id"].as_str().unwrap();
    let profile = f.public(&format!("/api/v1/accounts/{id}")).await;
    assert_eq!(profile["acct"], "team");
    assert_eq!(v1["contact_account"], profile);
    assert_eq!(v2["contact"]["account"], profile);
    assert_eq!(
        (&v1["languages"], &v2["languages"]),
        (&sent["languages"], &sent["languages"])
    );
    let about = f.public("/api/v1/instance/extended_description").await;
    let content = about["content"].as_str().unwrap();
    assert!(
        content.starts_with(&format!(
            "<p>{escaped}</p><p>See <a href=\"https://one.test/a?b=1&amp;c=2\""
        )),
        "{content}"
    );
    assert!(
        content.ends_with(".<br>Second line, @alex</p><p>[x](javascript:alert(1))</p>"),
        "{content}"
    );
    assert_eq!(content.matches("<a ").count(), 1);
    let date = about["updated_at"].as_str().unwrap();
    assert!(date.len() == 20 && date.ends_with('Z'), "{date}");
    let policy = f.public("/api/v1/instance/privacy_policy").await;
    assert_eq!(policy["content"], format!("<p>{escaped}</p>"));

    // The trail names long texts and the address without copying them.
    let event = f.event().await;
    assert_eq!(
        (&event["action"], &event["actor_user_id"]),
        (&json!("manage_instance"), &json!(f.alex))
    );
    assert_eq!(
        (&event["old_state"]["title"], &event["new_state"]["title"]),
        (&json!(""), &json!(markup))
    );
    assert_eq!(
        (
            &event["old_state"]["revision"],
            &event["new_state"]["revision"]
        ),
        (&json!(1), &json!(2))
    );
    assert_eq!(
        event["new_state"]["changed"],
        json!([
            "contact_account",
            "contact_email",
            "description",
            "extended_description",
            "languages",
            "privacy_policy",
            "title"
        ])
    );
    let recorded = event.to_string();
    assert!(!recorded.contains("help@one.test") && !recorded.contains("javascript"));

    // The policy keeps its date when something else changes.
    sqlx::raw_sql("UPDATE fedis.instance SET policy_at='2026-01-02 03:04:05.9+00'")
        .execute(&mut f.admin)
        .await
        .unwrap();
    assert_eq!(
        f.api("PATCH", PAGE, &bearer, r#"{"title":"Ours"}"#)
            .await
            .status,
        200
    );
    let policy = f.public("/api/v1/instance/privacy_policy").await;
    assert_eq!(policy["updated_at"], "2026-01-02T03:04:05Z");
    assert_eq!(
        f.api("PATCH", PAGE, &bearer, r#"{"privacy_policy":" \n "}"#)
            .await
            .status,
        200
    );
    assert_eq!(f.public("/api/v1/instance/privacy_policy").await, nothing);

    // A suspended contact disappears and returns. The setting stays.
    f.run("UPDATE fedis.accounts SET suspended=true WHERE username='team'")
        .await;
    let v2 = f.public("/api/v2/instance").await;
    assert_eq!(
        v2["contact"],
        json!({"email":"help@one.test","account":null})
    );
    assert_eq!(
        f.public("/api/v1/instance").await["contact_account"],
        Value::Null
    );
    let kept = f
        .api(
            "PATCH",
            PAGE,
            &bearer,
            r#"{"title":"Yours","contact_account":"team"}"#,
        )
        .await;
    assert_eq!(
        (kept.status, &kept.body["contact_account"]),
        (200, &json!("team"))
    );
    f.run("UPDATE fedis.accounts SET suspended=false WHERE username='team'")
        .await;
    assert_eq!(
        f.public("/api/v2/instance").await["contact"]["account"],
        profile
    );
    f.run("UPDATE fedis.accounts SET suspended=true WHERE username='alex'")
        .await;
    for name in ["alex", "nobody", "team@peer.test", "a b"] {
        let body = json!({"contact_account":name}).to_string();
        assert_eq!(
            f.api("PATCH", PAGE, &bearer, &body).await.status,
            422,
            "{name}"
        );
    }
    let body = r#"{"contact_account":"","contact_email":"","languages":[]}"#;
    assert_eq!(f.api("PATCH", PAGE, &bearer, body).await.status, 200);
    assert_eq!(
        f.public("/api/v2/instance").await["contact"],
        json!({"email":"","account":null})
    );
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn limits_and_refusals() {
    let mut f = fixture().await;
    let bearer = f.settings_desk("first", ADMIN).await;
    // Everything at its limit, even if every character takes twelve bytes
    let wide = |n: usize| "\\ud83d\\ude42".repeat(n);
    let longest = format!(
        r#"{{"title":"{}","description":"{}","extended_description":"{}","privacy_policy":"{}"}}"#,
        wide(100),
        wide(200),
        wide(20_000),
        wide(20_000)
    );
    let started = std::time::Instant::now();
    assert_eq!(f.api("PATCH", PAGE, &bearer, &longest).await.status, 200);
    let links = "https://one.test/a ".repeat(1_052);
    let dense = json!({"extended_description":links,"privacy_policy":"#a\n\n".repeat(5_000)});
    assert_eq!(
        f.api("PATCH", PAGE, &bearer, &dense.to_string())
            .await
            .status,
        200
    );
    assert!(started.elapsed() < LIMIT);
    let before = f.api("GET", PAGE, &bearer, "").await.body;
    let events = f.count(EVENTS).await;
    let long = |n: usize| "a".repeat(n);
    let mut refused: Vec<String> = [
        json!({"title":long(101)}),
        json!({"title":"a\nb"}),
        json!({"title":"a\u{0}b"}),
        json!({"title":null}),
        json!({"title":1}),
        json!({"description":long(201)}),
        json!({"description":"a\u{7}"}),
        json!({"extended_description":long(20_001)}),
        json!({"privacy_policy":long(20_001)}),
        json!({"contact_email":"help"}),
        json!({"contact_email":"help@localhost"}),
        json!({"contact_email":"a b@one.test"}),
        json!({"contact_email":"a@b@one.test"}),
        json!({"contact_email":"a@127.0.0.1"}),
        json!({"contact_email":"a@one.test?cc=b.test"}),
        json!({"contact_email":format!("{}@one.test", long(250))}),
        json!({"languages":"de"}),
        json!({"languages":["de","DE"]}),
        json!({"languages":["<b>"]}),
        json!({"languages":[null]}),
        json!({"languages":["aa","ab","ac","ad","ae","af","ag","ah","ai","aj","ak"]}),
        json!({"registrations":"true"}),
        json!({"domain":"two.test"}),
        json!({"revision":7}),
        json!([]),
    ]
    .iter()
    .map(Value::to_string)
    .collect();
    refused.extend(["".into(), "{".into(), r#"{"title":"a","title":"b"}"#.into()]);
    for body in &refused {
        assert_eq!(
            f.api("PATCH", PAGE, &bearer, body).await.status,
            422,
            "{body}"
        );
    }
    let huge = json!({"title":long(600_000)}).to_string();
    assert_eq!(f.api("PATCH", PAGE, &bearer, &huge).await.status, 413);
    for text in [
        json!(""),
        json!(" \n "),
        json!(long(1_001)),
        json!("a\u{1b}"),
        json!(null),
    ] {
        let body = json!({"text":text}).to_string();
        assert_eq!(
            f.api("POST", RULES, &bearer, &body).await.status,
            422,
            "{body}"
        );
    }
    // Neither the same values nor nothing at all count as a change.
    for body in ["{}", r#"{"languages":[],"registrations":false}"#] {
        assert_eq!(f.api("PATCH", PAGE, &bearer, body).await.body, before);
    }
    assert_eq!(f.api("GET", PAGE, &bearer, "").await.body, before);
    assert_eq!(f.count(EVENTS).await, events);

    // The page of a colleague is out of date after any change, also by SQL.
    let guard = |revision: &str| format!("X-Instance-Revision: {revision}");
    let shown = before["revision"].to_string();
    f.run("UPDATE fedis.instance SET public_signup=true WHERE singleton")
        .await;
    let after = f.api("GET", PAGE, &bearer, "").await.body;
    assert_eq!(
        (&after["registrations"], &after["updated_by"]),
        (&json!(true), &Value::Null)
    );
    assert_ne!(after["revision"], before["revision"]);
    let closing = r#"{"registrations":false}"#;
    let stale = f
        .guarded("PATCH", PAGE, &bearer, &guard(&shown), closing)
        .await;
    assert_eq!(stale.status, 409);
    for wrong in ["0", "-1", "a", "1, 2"] {
        let answer = f
            .guarded("PATCH", PAGE, &bearer, &guard(wrong), closing)
            .await;
        assert_eq!(answer.status, 422, "{wrong}");
    }
    assert_eq!(f.api("GET", PAGE, &bearer, "").await.body, after);
    // Of two changes at once only one can have seen the current page.
    let guard = guard(&after["revision"].to_string());
    let (one, two) = tokio::join!(
        f.guarded("PATCH", PAGE, &bearer, &guard, r#"{"title":"One"}"#),
        f.guarded("PATCH", PAGE, &bearer, &guard, r#"{"title":"Two"}"#)
    );
    let mut both = [one.status, two.status];
    both.sort();
    assert_eq!(both, [200, 409]);

    // Without an audit event there is no change.
    let before = f.api("GET", PAGE, &bearer, "").await.body;
    f.run("ALTER TABLE fedis.audit_events ADD CONSTRAINT broken CHECK (action NOT LIKE 'manage_%') NOT VALID").await;
    for (method, path, body) in [
        ("PATCH", PAGE, r#"{"title":"Three","registrations":false}"#),
        ("POST", RULES, r#"{"text":"Be kind"}"#),
    ] {
        assert_eq!(
            f.api(method, path, &bearer, body).await.status,
            503,
            "{path}"
        );
    }
    f.run("ALTER TABLE fedis.audit_events DROP CONSTRAINT broken")
        .await;
    assert_eq!(f.api("GET", PAGE, &bearer, "").await.body, before);
    assert_eq!(f.api("GET", RULES, &bearer, "").await.body, json!([]));
    assert_eq!(
        f.api("POST", RULES, &bearer, r#"{"text":"Be kind"}"#)
            .await
            .status,
        200
    );

    // Everybody without the grant, and the wrong kind of bearer
    let [_, band, ..] = f.members;
    let web = f.remember().await;
    let client = f.open(&web, band).await;
    let other = f
        .settings_desk(
            "other",
            &[("manage_domain", "peer.test"), ("read_audit", "instance")],
        )
        .await;
    let before = f.count(EVENTS).await;
    // The new appointment has ended the first bearer.
    for (bearer, status) in [("", 401), (&*client, 403), (&*other, 403), (&*bearer, 401)] {
        for (method, path, body) in [
            ("GET", PAGE, ""),
            ("PATCH", PAGE, r#"{"title":"Mine"}"#),
            ("GET", RULES, ""),
            ("GET", "/api/v1/admin/rules/1", ""),
            ("GET", "/api/v1/admin/rules/9", ""),
            ("POST", RULES, r#"{"text":"Mine"}"#),
            ("PATCH", "/api/v1/admin/rules/1", r#"{"text":"Mine"}"#),
            ("DELETE", "/api/v1/admin/rules/1", ""),
        ] {
            let answer = f.api(method, path, bearer, body).await;
            assert_eq!(answer.status, status, "{method} {path}");
        }
    }
    assert_eq!(f.count(EVENTS).await, before);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn rules_keep_their_number() {
    let mut f = fixture().await;
    let bearer = f.settings_desk("first", SETTINGS).await;
    // Rules of an operator stay, and a new one avoids their numbers.
    f.run("INSERT INTO fedis.report_rules VALUES(1,4,'No advertising'),(2,1,'No <b>spam</b>')")
        .await;
    let kind = f
        .api("POST", RULES, &bearer, r#"{"text":" Be kind\r\n& brief "}"#)
        .await;
    assert_eq!(kind.status, 200);
    assert_eq!(
        kind.body,
        json!({"id":"3","text":"Be kind\n& brief","revision":1,"retired_at":null})
    );
    let entity = |id: &str, text: &str| json!({"id":id,"text":text,"hint":"","translations":{}});
    let all = json!([
        entity("1", "No advertising"),
        entity("2", "No <b>spam</b>"),
        entity("3", "Be kind\n& brief")
    ]);
    assert_eq!(f.public("/api/v1/instance/rules").await, all);
    assert_eq!(f.public("/api/v1/instance").await["rules"], all);
    assert_eq!(f.public("/api/v2/instance").await["rules"], all);

    let [_, band, ..] = f.members;
    let web = f.remember().await;
    let client = f.open(&web, band).await;
    let subject: i64 = sqlx::query_scalar("SELECT id FROM fedis.accounts WHERE username='team'")
        .fetch_one(&mut f.admin)
        .await
        .unwrap();
    let report = json!({"account_id":subject.to_string(),"rule_ids":["1","3"]}).to_string();
    assert_eq!(
        f.api("POST", "/api/v1/reports", &client, &report)
            .await
            .status,
        200
    );

    // Editing raises the revision, retiring hides the rule. The number stays.
    let first = "/api/v1/admin/rules/1";
    let words = r#"{"text":"No selling"}"#;
    let edited = f
        .guarded("PATCH", first, &bearer, "X-Rule-Revision: 4", words)
        .await;
    assert_eq!(
        edited.body,
        json!({"id":"1","text":"No selling","revision":5,"retired_at":null})
    );
    let event = f.event().await;
    assert_eq!(event["action"], "manage_rule");
    assert_eq!(
        (&event["old_state"]["text"], &event["new_state"]["text"]),
        (&json!("No advertising"), &json!("No selling"))
    );
    let events = f.count(EVENTS).await;
    assert_eq!(
        f.api("PATCH", first, &bearer, words).await.body,
        edited.body
    );
    assert_eq!(f.count(EVENTS).await, events);
    for method in ["PATCH", "DELETE"] {
        let body = if method == "PATCH" {
            r#"{"text":"Old"}"#
        } else {
            ""
        };
        let stale = f
            .guarded(method, first, &bearer, "X-Rule-Revision: 4", body)
            .await;
        assert_eq!(stale.status, 409, "{method}");
        assert_eq!(
            f.api(method, "/api/v1/admin/rules/9", &bearer, body)
                .await
                .status,
            404
        );
    }
    let retired = f.api("DELETE", first, &bearer, "").await;
    assert_eq!(
        (retired.status, &retired.body["revision"]),
        (200, &json!(6))
    );
    assert!(retired.body["retired_at"].is_string());
    assert_eq!(f.api("GET", first, &bearer, "").await.body, retired.body);
    assert_eq!(
        f.api("GET", "/api/v1/admin/rules/9", &bearer, "")
            .await
            .status,
        404
    );
    assert_eq!(f.api("PATCH", first, &bearer, words).await.status, 404);
    assert_eq!(f.api("DELETE", first, &bearer, "").await.status, 404);
    let rest = f.public("/api/v1/instance/rules").await;
    assert_eq!(
        rest,
        json!([
            entity("2", "No <b>spam</b>"),
            entity("3", "Be kind\n& brief")
        ])
    );
    assert_eq!(
        f.api("GET", RULES, &bearer, "")
            .await
            .body
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // The case keeps the words of its time. Somebody may still have the
    // retired rule on the screen.
    assert_eq!(
        f.api("POST", "/api/v1/reports", &client, &report)
            .await
            .status,
        200
    );
    let kept: Vec<String> = sqlx::query_scalar("SELECT rules::text FROM fedis.reports ORDER BY id")
        .fetch_all(&mut f.admin)
        .await
        .unwrap();
    let kept: Vec<Value> = kept
        .iter()
        .map(|text| serde_json::from_str(text).unwrap())
        .collect();
    let brief = json!({"id":3,"revision":1,"description":"Be kind\n& brief"});
    assert_eq!(
        kept,
        [
            json!([{"id":1,"revision":4,"description":"No advertising"}, brief]),
            json!([{"id":1,"revision":6,"description":"No selling"}, brief]),
        ]
    );

    // Retired rules do not count, but one that is just being added does.
    f.run("INSERT INTO fedis.report_rules(id,description) SELECT i,'Rule '||i FROM generate_series(4,50) i").await;
    let mut other = connect(&f.cluster.primary()).await.unwrap();
    sqlx::raw_sql("BEGIN; INSERT INTO fedis.report_rules(id,description) VALUES(51,'Last')")
        .execute(&mut other)
        .await
        .unwrap();
    let (full, _) = tokio::join!(f.api("POST", RULES, &bearer, r#"{"text":"One"}"#), async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        sqlx::raw_sql("COMMIT").execute(&mut other).await.unwrap();
    });
    assert_eq!(full.status, 422);
    let second = "/api/v1/admin/rules/2";
    assert_eq!(f.api("DELETE", second, &bearer, "").await.status, 200);
    let added = f.api("POST", RULES, &bearer, r#"{"text":"One"}"#).await;
    assert_eq!((added.status, &added.body["id"]), (200, &json!("52")));
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn closing_sign_up_discards_requests() {
    let mut f = fixture().await;
    let bearer = f.settings_desk("first", SETTINGS).await;
    let open = r#"{"registrations":true}"#;
    let request = "INSERT INTO fedis.browser_sessions(digest,idle_until,ends_at)
            VALUES (sha256('guest'),now()+interval '1 minute',now()+interval '1 hour') ON CONFLICT DO NOTHING;
         INSERT INTO fedis.signup_requests(browser,email,proof,expires)
            VALUES (sha256('guest'),'new@one.test',sha256('code'),now()+interval '15 minutes');
         SELECT fedis.queue_signup('new@one.test','signup',sha256('code'),sha256('guest'),decode(repeat('00',64),'hex'));";
    const PENDING: &str = "SELECT (SELECT count(*) FROM fedis.signup_requests)
        + (SELECT count(*) FROM fedis.signup_outbox) + (SELECT count(*) FROM fedis.jobs WHERE kind='mail')";
    // Nobody can sign up without mail, so staff cannot open it either.
    for body in [open, r#"{"title":"Open","registrations":true}"#] {
        assert_eq!(f.api("PATCH", PAGE, &bearer, body).await.status, 422);
    }
    let page = f.api("GET", PAGE, &bearer, "").await.body;
    assert_eq!(
        (&page["title"], &page["registrations"]),
        (&json!(""), &json!(false))
    );
    assert_eq!(f.count(EVENTS).await, 0);
    let without = f.port;
    f.port = f.start_with_mail(fedis::LocalMail::default()).await;
    let saved = f.api("PATCH", PAGE, &bearer, open).await;
    assert_eq!(
        (
            saved.status,
            &saved.body["registrations"],
            &saved.body["mail_delivery"]
        ),
        (200, &json!(true), &json!(true))
    );
    assert_eq!(f.public("/api/v1/instance").await["registrations"], true);
    // Without mail visitors read the truth, whatever the switch says.
    f.port = without;
    assert_eq!(f.public("/api/v1/instance").await["registrations"], false);
    assert_eq!(
        f.public("/api/v2/instance").await["registrations"]["enabled"],
        false
    );
    f.run(request).await;
    assert_eq!(f.count(PENDING).await, 3);
    assert_eq!(
        f.api("PATCH", PAGE, &bearer, r#"{"title":"Still open"}"#)
            .await
            .status,
        200
    );
    assert_eq!(f.count(PENDING).await, 3);
    let closed = f
        .api("PATCH", PAGE, &bearer, r#"{"registrations":false}"#)
        .await;
    assert_eq!(
        (closed.status, &closed.body["registrations"]),
        (200, &json!(false))
    );
    assert_eq!(f.count(PENDING).await, 0);
    assert_eq!(
        f.event().await["new_state"]["changed"],
        json!(["registrations"])
    );

    // The switch for operators does the same.
    f.run("UPDATE fedis.instance SET public_signup=true WHERE singleton")
        .await;
    f.run(request).await;
    f.run("UPDATE fedis.instance SET public_signup=false WHERE singleton")
        .await;
    assert_eq!(f.count(PENDING).await, 0);
}
