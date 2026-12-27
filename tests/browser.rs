#![cfg(unix)]
#[allow(dead_code)]
mod support;

use fedis::{
    database::{connect, migrate},
    session::{Authentication::VerifiedPasskey, authenticate},
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, PgPool};
use std::time::Duration;
use support::Cluster;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const ORIGIN: &str = "Origin: https://one.test";
const JSON: &str = "Content-Type: application/json";
const LIMIT: Duration = Duration::from_secs(6);

struct Fixture {
    cluster: Cluster,
    admin: PgConnection,
    port: u16,
    alex: i64,
    /// Alex owns the first two and edits the third. Jo owns only the third.
    members: [i64; 4],
}

struct Answer {
    status: u16,
    cookies: Vec<String>,
    link: Option<String>,
    body: Value,
}

fn digest(secret: &str) -> Vec<u8> {
    Sha256::digest(secret).to_vec()
}

async fn fixture() -> Fixture {
    let cluster = Cluster::start(19);
    let mut admin = connect(&cluster.primary()).await.unwrap();
    sqlx::raw_sql(
        "CREATE ROLE fedis_migrator LOGIN; CREATE ROLE fedis_runtime LOGIN;
         CREATE ROLE fedis_operator NOLOGIN; CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    migrate(&cluster.primary().username("fedis_migrator"), "one.test")
        .await
        .unwrap();
    sqlx::raw_sql(
        "SELECT fedis.provision_owner('alex@one.test','alex',sha256('alex'));
         SELECT fedis.provision_owner('spare@one.test','band',sha256('band'));
         SELECT fedis.provision_owner('jo@one.test','team',sha256('team'));
         UPDATE fedis.users SET state='active',handoff_digest=NULL,handoff_expires_at=NULL;
         INSERT INTO fedis.account_memberships(account_id,user_id,role)
            SELECT a.id,u.id,CASE a.username WHEN 'band' THEN 'owner' ELSE 'editor' END
            FROM fedis.accounts a, fedis.users u
            WHERE a.username IN ('band','team') AND u.email='alex@one.test' ORDER BY a.username;
         INSERT INTO fedis.membership_permissions
            SELECT m.id,p.name,p.allowed FROM fedis.account_memberships m,
                (VALUES ('edit_profile',true),('upload_media',false)) p(name,allowed)
            WHERE m.role='editor';
         INSERT INTO fedis.oauth_applications(client_id,secret_digest,name,callbacks,scopes)
            VALUES (repeat('a',64),sha256('secret'),'Other','{https://a.test/}','{read,write,push}');",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    let alex = sqlx::query_scalar("SELECT id FROM fedis.users WHERE email='alex@one.test'")
        .fetch_one(&mut admin)
        .await
        .unwrap();
    let members: Vec<i64> = sqlx::query_scalar(
        "SELECT m.id FROM fedis.account_memberships m JOIN fedis.accounts a ON a.id=m.account_id
         JOIN fedis.users u ON u.id=m.user_id WHERE u.email<>'spare@one.test'
         ORDER BY u.id<>$1,a.username",
    )
    .bind(alex)
    .fetch_all(&mut admin)
    .await
    .unwrap();
    let pool = PgPool::connect_with(cluster.primary().username("fedis_runtime"))
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(fedis::serve(
        listener,
        pool,
        "one.test".into(),
        std::future::pending(),
    ));
    Fixture {
        cluster,
        admin,
        port,
        alex,
        members: members.try_into().unwrap(),
    }
}

impl Fixture {
    async fn runtime(&self) -> PgConnection {
        connect(&self.cluster.primary().username("fedis_runtime"))
            .await
            .unwrap()
    }

    async fn send(&self, method: &str, path: &str, headers: &[&str], body: &str) -> Answer {
        let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", self.port))
            .await
            .unwrap();
        let host = if headers.iter().any(|h| h.starts_with("Host:")) {
            ""
        } else {
            "Host: one.test\r\n"
        };
        let request = format!(
            "{method} {path} HTTP/1.1\r\n{host}Connection: close\r\nContent-Length: {}\r\n{}\r\n{body}",
            body.len(),
            headers
                .iter()
                .map(|h| format!("{h}\r\n"))
                .collect::<String>()
        );
        socket.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        tokio::time::timeout(LIMIT, socket.read_to_string(&mut response))
            .await
            .unwrap()
            .unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        if head[9..12].starts_with('2')
            && (matches!(path, "/browser" | "/access" | "/team")
                || path.starts_with("/api/v1/admin/action_logs"))
        {
            assert!(head.contains("cache-control: no-store"), "{head}");
        }
        Answer {
            status: head[9..12].parse().unwrap(),
            cookies: head
                .lines()
                .filter_map(|line| line.strip_prefix("set-cookie: "))
                .map(Into::into)
                .collect(),
            link: head
                .lines()
                .find_map(|line| line.strip_prefix("link: ").map(Into::into)),
            body: serde_json::from_str(body).unwrap_or(Value::Null),
        }
    }

    async fn browser(&self, cookie: &str, body: Value) -> Answer {
        let cookie = format!("Cookie: {cookie}");
        self.send(
            "POST",
            "/browser",
            &[ORIGIN, JSON, &cookie],
            &body.to_string(),
        )
        .await
    }

    /// Sign Alex in without a real credential. Returns the cookie and form token.
    async fn login(&mut self) -> (String, String) {
        let page = self.send("GET", "/session", &[], "").await;
        let (_, value) = page.cookies[0].split_once('=').unwrap();
        let id = authenticate(&mut self.admin, &value[..64], self.alex, VerifiedPasskey)
            .await
            .unwrap()
            .unwrap();
        let csrf = hex::encode(digest(&format!("csrf:{id}")));
        (format!("__Host-fedis={id}"), csrf)
    }

    async fn remember(&mut self) -> String {
        let (session, csrf) = self.login().await;
        self.remember_with(&session, &csrf).await
    }

    async fn remember_with(&self, cookies: &str, csrf: &str) -> String {
        let answer = self
            .send(
                "POST",
                "/browser",
                &[
                    ORIGIN,
                    JSON,
                    &format!("Cookie: {cookies}"),
                    &format!("X-CSRF-Token: {csrf}"),
                ],
                r#"{"action":"remember"}"#,
            )
            .await;
        assert_eq!(answer.status, 204);
        let [cookie] = &answer.cookies[..] else {
            panic!("expected one cookie")
        };
        let (value, flags) = cookie.split_once(';').unwrap();
        assert_eq!(
            flags,
            " Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=34560000"
        );
        assert_eq!(value.len(), "__Host-fedis-web=".len() + 64);
        value.to_owned()
    }

    async fn open(&self, web: &str, member: i64) -> String {
        let answer = self
            .browser(
                web,
                json!({"action":"open","membership":member.to_string()}),
            )
            .await;
        assert_eq!(answer.status, 200);
        assert!(answer.cookies.is_empty());
        assert_eq!(answer.body["membership"], member.to_string());
        answer.body["access_token"].as_str().unwrap().to_owned()
    }

    async fn api(&self, method: &str, path: &str, bearer: &str, body: &str) -> Answer {
        let authorization = format!("Authorization: Bearer {bearer}");
        self.send(method, path, &[&authorization, JSON], body).await
    }

    async fn identity(&self, bearer: &str) -> Answer {
        self.api("GET", "/api/v1/accounts/verify_credentials", bearer, "")
            .await
    }

    async fn check(&mut self, query: &'static str) -> bool {
        sqlx::query_scalar(query)
            .fetch_one(&mut self.admin)
            .await
            .unwrap()
    }

    async fn run(&mut self, statement: &'static str) {
        sqlx::raw_sql(statement)
            .execute(&mut self.admin)
            .await
            .unwrap();
    }
}

fn ended(answer: &Answer) {
    assert_eq!(answer.status, 403);
    let [cookie] = &answer.cookies[..] else {
        panic!("expected one cookie")
    };
    assert!(cookie.starts_with("__Host-fedis-web=;") && cookie.ends_with("Max-Age=0"));
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn profiles_and_refusals() {
    let mut f = fixture().await;
    let [alex, band, team, jo] = f.members;

    // Visitors get an answer without any row or cookie.
    for _ in 0..20 {
        let visit = f
            .send("POST", "/browser", &[ORIGIN, JSON], r#"{"action":"open"}"#)
            .await;
        assert_eq!((visit.status, visit.cookies.len()), (204, 0));
    }
    assert!(
        f.check(
            "SELECT NOT EXISTS (SELECT FROM fedis.browser_sessions)
                AND NOT EXISTS (SELECT FROM fedis.browser_grants)",
        )
        .await
    );

    let (session, csrf) = f.login().await;
    let web = f.remember_with(&session, &csrf).await;
    let both = format!("Cookie: {session}; {web}");
    let token = format!("X-CSRF-Token: {csrf}");
    let secret = web.split_once('=').unwrap().1;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT count(*)=1 AND bool_and(digest=$1 AND user_id=$2
                AND idle_until BETWEEN now()+interval '29 days' AND now()+interval '30 days'
                AND ends_at BETWEEN now()+interval '399 days' AND now()+interval '400 days')
             FROM fedis.browser_grants",
        )
        .bind(digest(secret))
        .bind(f.alex)
        .fetch_one(&mut f.admin)
        .await
        .unwrap()
    );
    for action in ["remember", "open", "forget"] {
        let body = json!({"action":action}).to_string();
        for headers in [
            &[JSON, &both, &token][..],
            &["Origin: https://other.test", JSON, &both, &token],
            &["Origin: null", JSON, &both, &token],
            &[ORIGIN, ORIGIN, JSON, &both, &token],
            &[ORIGIN, "Content-Type: text/plain", &both, &token],
            &[ORIGIN, JSON, &both, &token, "Host: other.test"],
            &[
                ORIGIN,
                JSON,
                &both,
                &token,
                "Cookie: __Host-fedis-web=short",
            ],
        ] {
            assert_eq!(f.send("POST", "/browser", headers, &body).await.status, 403);
        }
        let mut extra = json!({"action":action,"scope":"admin:read"});
        let refused = f
            .send(
                "POST",
                "/browser",
                &[ORIGIN, JSON, &both, &token],
                &extra.to_string(),
            )
            .await;
        assert_eq!(refused.status, 403);
        extra["action"] = json!("elevate");
        assert_eq!(f.browser(&web, extra).await.status, 403);
        assert_eq!(f.send("GET", "/browser", &[&both], "").await.status, 405);
    }
    // Only a complete login with its form token creates a grant.
    let anonymous = f.send("GET", "/session", &[], "").await.cookies[0].clone();
    let anonymous = anonymous.split(';').next().unwrap();
    let id = anonymous.split_once('=').unwrap().1;
    let own = format!(
        "X-CSRF-Token: {}",
        hex::encode(digest(&format!("csrf:{id}")))
    );
    for (cookie, token) in [
        (session.as_str(), "X-Other: 1"),
        (&session, &own),
        (anonymous, &own),
        (&web, &token),
    ] {
        let cookie = format!("Cookie: {cookie}");
        let body = r#"{"action":"remember"}"#;
        let answer = f
            .send("POST", "/browser", &[ORIGIN, JSON, &cookie, token], body)
            .await;
        assert_eq!((answer.status, answer.cookies.len()), (403, 0));
    }

    // Several profiles need a choice. Two tabs then act for different ones.
    let choice = f.browser(&web, json!({"action":"open"})).await;
    assert_eq!(choice.status, 200);
    assert_eq!(choice.body.as_object().unwrap().len(), 1);
    let listed: Vec<_> = choice.body["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["membership"].clone(),
                p["account"]["acct"].clone(),
                p["role"].clone(),
            )
        })
        .collect();
    let mut expected = [
        (alex, "alex", "owner"),
        (band, "band", "owner"),
        (team, "team", "editor"),
    ];
    expected.sort();
    assert_eq!(
        listed,
        expected.map(|(id, name, role)| (json!(id.to_string()), json!(name), json!(role)))
    );
    let request = json!({"action":"open","membership":team.to_string()});
    let opened = f.browser(&web, request).await.body;
    assert_eq!(opened["token_type"], "Bearer");
    assert_eq!(opened["scope"], "read write follow push");
    assert!((3590..=3600).contains(&opened["expires_in"].as_i64().unwrap()));
    assert_eq!(opened["profiles"][0]["membership"], team.to_string());
    assert_eq!(
        opened["profiles"][0]["permissions"],
        json!([
            "publish_public",
            "publish_unlisted",
            "edit_public",
            "edit_unlisted",
            "edit_profile"
        ])
    );
    assert_eq!(
        opened["profiles"][1]["permissions"]
            .as_array()
            .unwrap()
            .len(),
        18
    );
    let editing = opened["access_token"].as_str().unwrap();
    let owning = f.open(&web, band).await;
    let reloaded = f.open(&web, band).await;
    assert!(owning != reloaded);
    assert_eq!(f.identity(editing).await.body, opened["account"]);
    for bearer in [&owning, &reloaded] {
        assert_eq!(f.identity(bearer).await.body["username"], "band");
    }
    for (member, status) in [
        (jo.to_string(), 404),
        ("0".into(), 404),
        ("team".into(), 403),
    ] {
        let answer = f
            .browser(&web, json!({"action":"open","membership":member}))
            .await;
        assert_eq!((answer.status, answer.cookies.len()), (status, 0));
    }
    // Every permission the database can store is reported to an owner.
    let stored: Vec<String> = sqlx::query_scalar(
        "SELECT m[1] FROM pg_constraint, regexp_matches(pg_get_constraintdef(oid),'''([a-z_]+)''','g') m
         WHERE conname='membership_permissions_permission_check'",
    )
    .fetch_all(&mut f.admin)
    .await
    .unwrap();
    assert_eq!(stored.len(), 18);
    for name in stored {
        let owned = opened["profiles"][1]["permissions"].as_array().unwrap();
        assert!(owned.contains(&json!(name)), "{name}");
    }

    // The grant is neither a login nor an admin credential.
    for (path, body) in [
        ("/team", r#"{"action":"inbox"}"#),
        ("/passkeys", r#"{"action":"begin_registration"}"#),
        ("/password", r#"{"action":"begin"}"#),
        ("/totp", r#"{"action":"begin"}"#),
        ("/recovery", r#"{"action":"codes"}"#),
    ] {
        let cookie = format!("Cookie: {web}");
        let answer = f
            .send("POST", path, &[ORIGIN, JSON, &cookie, &token], body)
            .await;
        assert_eq!(answer.status, 403, "{path}");
    }
    let denied = f
        .api("GET", "/api/v1/admin/domain_blocks", &owning, "")
        .await;
    assert!(matches!(denied.status, 401 | 403));
    assert!(
        f.check("SELECT bool_and(NOT scopes::text ~ 'admin') FROM fedis.issued_tokens")
            .await
    );

    // Application 0 is out of reach for consent, tokens, enrollment and the API.
    let query = "/oauth/authorize?response_type=code&client_id=fedis-web&redirect_uri=";
    for callback in ["", "https%3A%2F%2Fone.test%2F"] {
        let path = format!("{query}{callback}");
        assert_eq!(f.send("GET", &path, &[], "").await.status, 400);
    }
    let revoke = json!({"client_id":"fedis-web","client_secret":"","token":owning}).to_string();
    assert_eq!(
        f.send("POST", "/oauth/revoke", &[JSON], &revoke)
            .await
            .status,
        401
    );
    assert_eq!(f.identity(&owning).await.status, 200);
    let mut runtime = f.runtime().await;
    for (statement, code) in [
        ("SELECT fedis.enroll_client('fedis-web')", "23514"),
        ("UPDATE fedis.oauth_applications SET callbacks='{https://a.test/}' WHERE id=0", "23514"),
        ("INSERT INTO fedis.oauth_applications(client_id,secret_digest,name,callbacks,scopes)
          VALUES ('x',sha256('x'),'x','{}','{read}')", "23514"),
        ("INSERT INTO fedis.issued_tokens(token_digest,membership_id,application_id,grant_generation,scopes)
          SELECT sha256('x'),membership_id,0,0,'{read}' FROM fedis.issued_tokens", "23514"),
        ("INSERT INTO fedis.issued_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes,expires_at)
          SELECT sha256('x'),sha256('x'),membership_id,1,0,'cb','{read}',now() FROM fedis.issued_tokens", "23514"),
    ] {
        let error = sqlx::query(statement).execute(&mut f.admin).await.unwrap_err();
        assert_eq!(error.as_database_error().unwrap().code().as_deref(), Some(code));
        assert!(sqlx::query(statement).execute(&mut runtime).await.is_err());
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn signing_out_and_limits() {
    let mut f = fixture().await;
    let [alex, band, team, _] = f.members;

    // Forgetting ends the session as well. A copied cookie gains nothing.
    let (session, csrf) = f.login().await;
    let web = f.remember_with(&session, &csrf).await;
    let bearer = f.open(&web, alex).await;
    for _ in 0..2 {
        let answer = f
            .browser(&format!("{session}; {web}"), json!({"action":"forget"}))
            .await;
        assert_eq!((answer.status, answer.cookies.len()), (204, 2));
        assert!(answer.cookies.iter().all(|c| c.ends_with("Max-Age=0")));
        ended(&f.browser(&web, json!({"action":"open"})).await);
        assert_eq!(f.identity(&bearer).await.status, 401);
        let cookie = format!("Cookie: {session}");
        assert_eq!(f.send("GET", "/session", &[&cookie], "").await.status, 403);
    }

    // The older form ends the grant too, but only that of its own browser.
    let other = f.remember().await;
    let (session, csrf) = f.login().await;
    let web = f.remember_with(&session, &csrf).await;
    let bearer = f.open(&web, alex).await;
    let cookies = format!("Cookie: {session}; {web}");
    let form = format!("csrf={csrf}");
    let headers = [
        ORIGIN,
        "Content-Type: application/x-www-form-urlencoded",
        &cookies,
    ];
    let answer = f.send("POST", "/logout", &headers, &form).await;
    assert_eq!((answer.status, answer.cookies.len()), (204, 2));
    ended(&f.browser(&web, json!({"action":"open"})).await);
    assert_eq!(f.identity(&bearer).await.status, 401);
    let surviving = f.open(&other, alex).await;

    // A new login replaces the grant this browser presents.
    let (session, csrf) = f.login().await;
    let replacement = f.remember_with(&format!("{session}; {other}"), &csrf).await;
    ended(&f.browser(&other, json!({"action":"open"})).await);
    assert_eq!(f.identity(&surviving).await.status, 401);

    // Keep 32 bearers per grant. The oldest makes room, in any profile.
    let mut bearers = vec![
        f.open(&replacement, team).await,
        f.open(&replacement, alex).await,
    ];
    for _ in 0..31 {
        bearers.push(f.open(&replacement, band).await);
    }
    assert_eq!(f.identity(&bearers[0]).await.status, 401);
    assert_eq!(f.identity(&bearers[1]).await.status, 200);
    assert_eq!(f.identity(&bearers[32]).await.status, 200);
    assert!(f.check("SELECT count(*)=32 FROM fedis.issued_tokens").await);
    f.run("UPDATE fedis.issued_tokens SET expires_at=now()")
        .await;
    f.open(&replacement, alex).await;
    assert!(f.check("SELECT count(*)=1 FROM fedis.issued_tokens").await);

    // Keep 32 browsers per person and drop the one unused for longest.
    f.run(
        "INSERT INTO fedis.browser_grants(digest,user_id,idle_until,ends_at)
         SELECT sha256(i::text::bytea),user_id,idle_until-i*interval '1 hour',ends_at
         FROM fedis.browser_grants, generate_series(1,31) i",
    )
    .await;
    let newest = f.remember().await;
    assert!(
        f.check("SELECT count(*)=32 AND bool_and(digest<>sha256('31')) FROM fedis.browser_grants")
            .await
    );
    f.open(&replacement, alex).await;

    // Both deadlines end the grant. Use only ever extends the first.
    f.run("UPDATE fedis.browser_grants SET ends_at=now()+interval '10 minutes'")
        .await;
    let short = f
        .browser(
            &newest,
            json!({"action":"open","membership":alex.to_string()}),
        )
        .await;
    assert!(short.body["expires_in"].as_i64().unwrap() <= 600);
    f.run("UPDATE fedis.browser_grants SET ends_at=now()").await;
    ended(&f.browser(&newest, json!({"action":"open"})).await);
    f.run("UPDATE fedis.browser_grants SET ends_at=now()+interval '1 day',idle_until=now()")
        .await;
    ended(&f.browser(&replacement, json!({"action":"open"})).await);
    let last = f.remember().await;
    assert!(f.check("SELECT count(*)=1 FROM fedis.browser_grants").await);

    // One remaining profile needs no choice, none leaves only the list.
    f.run(
        "DELETE FROM fedis.account_memberships m USING fedis.accounts a
         WHERE a.id=m.account_id AND (a.username='band' OR m.role='editor')",
    )
    .await;
    let only = f.browser(&last, json!({"action":"open"})).await.body;
    assert_eq!(only["membership"], alex.to_string());
    f.run("UPDATE fedis.accounts SET suspended=true").await;
    let none = f.browser(&last, json!({"action":"open"})).await;
    assert_eq!((none.status, none.body), (200, json!({"profiles":[]})));
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn expiry_reaches_every_reader() {
    let mut f = fixture().await;
    let [alex, band, ..] = f.members;
    let web = f.remember().await;
    let short = f.open(&web, alex).await;
    let long = f.open(&web, alex).await;
    // Another OAuth client keeps its token without any deadline.
    let oauth = "0".repeat(64);
    sqlx::query(
        "INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
         VALUES ($1,sha256('code'),$2,1,0,'https://a.test/','{read,write,push}')",
    )
    .bind(digest(&oauth))
    .bind(alex)
    .execute(&mut f.admin)
    .await
    .unwrap();

    // Any function reading tokens goes through the view or verify_token.
    let unchecked: Vec<String> = sqlx::query_scalar(
        "SELECT proname::text FROM pg_proc WHERE pronamespace='fedis'::regnamespace
         AND pg_get_functiondef(oid) ~ 'issued_tokens' AND pg_get_functiondef(oid) !~ 'verify_token'
         ORDER BY 1",
    )
    .fetch_all(&mut f.admin)
    .await
    .unwrap();
    assert_eq!(
        unchecked,
        ["elevate_browser", "open_browser", "revoke_app_token"]
    );

    let port = f.port;
    let stream = |bearer: String| {
        tokio_tungstenite::connect_async(format!(
            "ws://127.0.0.1:{port}/api/v1/streaming?stream=user&access_token={bearer}"
        ))
    };
    let (mut ending, _) = stream(short.clone()).await.unwrap();
    let (mut lasting, _) = stream(long.clone()).await.unwrap();
    let mut runtime = f.runtime().await;
    for bearer in [&short, &long, &oauth] {
        let code: i32 = sqlx::query_scalar(
            r#"SELECT code FROM fedis.push_subscription($1,'POST',repeat('x',64)::bytea,'{"policy":"all","alerts":{"follow":true}}')"#,
        )
        .bind(digest(bearer))
        .fetch_one(&mut runtime)
        .await
        .unwrap();
        assert_eq!(code, 200);
    }
    // Both bearers of the browser stand for one device. A colleague's follow reaches
    // it and the app.
    const FOLLOW: &str = "WITH edge AS (
            INSERT INTO fedis.local_follows(follower,followed,active)
            SELECT s.account_id,r.account_id,true FROM fedis.account_memberships s, fedis.account_memberships r
            WHERE s.id=$1 AND r.id=$2 RETURNING follower,followed,notification_event)
        SELECT fedis.add_alert(followed,follower,'follow',notification_event,NULL) FROM edge";
    sqlx::query(FOLLOW)
        .bind(band)
        .bind(alex)
        .execute(&mut f.admin)
        .await
        .unwrap();
    f.run("UPDATE fedis.jobs SET generation=1,lease_until=now()+interval '1 minute' WHERE kind='push'")
        .await;
    const DELIVERABLE: &str = "SELECT count(*) FROM fedis.push_attempts w
        CROSS JOIN LATERAL fedis.push_attempt(w.job_id,1)";
    let count: i64 = sqlx::query_scalar(DELIVERABLE)
        .fetch_one(&mut f.admin)
        .await
        .unwrap();
    assert_eq!(count, 2);

    // Expire one bearer during its stream. Nothing announces it.
    sqlx::query("UPDATE fedis.issued_tokens SET expires_at=clock_timestamp()+interval '1 second' WHERE token_digest=$1")
        .bind(digest(&short))
        .execute(&mut f.admin)
        .await
        .unwrap();
    assert_eq!(f.identity(&short).await.status, 200);
    let closed = tokio::time::timeout(LIMIT, ending.next()).await.unwrap();
    assert!(!matches!(closed, Some(Ok(m)) if m.is_text()));
    assert!(
        tokio::time::timeout(Duration::from_millis(1500), lasting.next())
            .await
            .is_err()
    );
    let post = r#"{"status":"late","visibility":"public"}"#;
    for (method, path, body) in [
        ("GET", "/api/v1/accounts/verify_credentials", ""),
        ("GET", "/api/v1/timelines/home", ""),
        ("GET", "/api/v1/notifications", ""),
        ("GET", "/api/v1/push/subscription", ""),
        ("POST", "/api/v1/statuses", post),
    ] {
        assert_eq!(
            f.api(method, path, &short, body).await.status,
            401,
            "{path}"
        );
    }
    let Err(tokio_tungstenite::tungstenite::Error::Http(refused)) = stream(short.clone()).await
    else {
        panic!("expected rejection")
    };
    assert_eq!(refused.status(), 401);
    let count: i64 = sqlx::query_scalar(DELIVERABLE)
        .fetch_one(&mut f.admin)
        .await
        .unwrap();
    // The browser is still signed in, so its alerts go on.
    assert_eq!(count, 2);
    let queued = "SELECT count(*) FROM fedis.push_attempts";
    let before: i64 = sqlx::query_scalar(queued)
        .fetch_one(&mut f.admin)
        .await
        .unwrap();
    sqlx::query(FOLLOW)
        .bind(f.members[3])
        .bind(alex)
        .execute(&mut f.admin)
        .await
        .unwrap();
    let after: i64 = sqlx::query_scalar(queued)
        .fetch_one(&mut f.admin)
        .await
        .unwrap();
    assert_eq!(after - before, 2);

    // The deadline passes after a request read its bearer. Publishing checks
    // again under its own lock and leaves nothing behind.
    let mut deadline = connect(&f.cluster.primary()).await.unwrap();
    let mut tx = deadline.begin().await.unwrap();
    sqlx::query(
        "UPDATE fedis.issued_tokens SET expires_at=clock_timestamp() WHERE token_digest=$1",
    )
    .bind(digest(&long))
    .execute(&mut *tx)
    .await
    .unwrap();
    let write = f.api("POST", "/api/v1/statuses", &long, post);
    let release = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        tx.commit().await.unwrap();
    };
    let (answer, ()) = tokio::join!(write, release);
    assert!(matches!(answer.status, 401 | 403), "{}", answer.status);
    assert!(f.check("SELECT NOT EXISTS (SELECT FROM fedis.posts)").await);
    assert_eq!(f.identity(&oauth).await.status, 200);
    assert_eq!(
        f.api("POST", "/api/v1/statuses", &oauth, post).await.status,
        200
    );
    assert_eq!(f.identity(&f.open(&web, alex).await).await.status, 200);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn revocation_races() {
    let mut f = fixture().await;
    let mut opener = f.runtime().await;
    let mut other = connect(&f.cluster.primary()).await.unwrap();
    const OPEN: &str = "SELECT member FROM fedis.open_browser(sha256('web'),$1,sha256('bearer'))";
    // Each case names what is left: no grant, or a grant without this profile.
    for (name, revoke, grant) in [
        ("sign-out", "SELECT fedis.sign_out(NULL,sha256('web'))", false),
        (
            "disablement",
            "SELECT fedis.disable_user(id) FROM fedis.users WHERE email='alex@one.test'",
            false,
        ),
        (
            "recovery",
            "SELECT fedis.replace_passkey(sha256('recovery'),id,gen_random_uuid()::text,sha256('key'),'key')
             FROM fedis.users WHERE email='alex@one.test'",
            false,
        ),
        (
            "membership",
            "DELETE FROM fedis.account_memberships WHERE role='editor'",
            true,
        ),
        (
            "suspension",
            "INSERT INTO fedis.account_decisions(account_id,actor_id,action,reason)
             SELECT account_id,user_id,'suspend','test' FROM fedis.account_memberships WHERE role='editor'",
            true,
        ),
    ] {
        for open_first in [true, false] {
            let mut reset = f.admin.begin().await.unwrap();
            sqlx::raw_sql(
                "UPDATE fedis.users SET state='active';
                 DELETE FROM fedis.browser_grants;
                 DELETE FROM fedis.browser_sessions;
                 INSERT INTO fedis.browser_grants(digest,user_id,idle_until,ends_at)
                    SELECT sha256('web'),id,now()+interval '1 day',now()+interval '1 day'
                    FROM fedis.users WHERE email='alex@one.test';
                 SELECT fedis.start_session(sha256('recovery'));
                 INSERT INTO fedis.recovery_interactions
                    SELECT id,sha256('recovery'),now()+interval '1 minute'
                    FROM fedis.users WHERE email='alex@one.test';",
            )
            .execute(&mut *reset)
            .await
            .unwrap();
            // Undo removal and suspension by moving to the profile's next state.
            sqlx::raw_sql(
                "DELETE FROM fedis.passkeys;
                 UPDATE fedis.account_decisions SET reversed_at=now(),reversed_by=1 WHERE reversed_at IS NULL;
                 INSERT INTO fedis.account_memberships(account_id,user_id,role)
                    SELECT a.id,u.id,'editor' FROM fedis.accounts a, fedis.users u
                    WHERE a.username='team' AND u.email='alex@one.test'
                    ON CONFLICT DO NOTHING;",
            )
            .execute(&mut *reset)
            .await
            .unwrap();
            let member: i64 = sqlx::query_scalar(
                "SELECT id FROM fedis.account_memberships WHERE role='editor'",
            )
            .fetch_one(&mut *reset)
            .await
            .unwrap();
            reset.commit().await.unwrap();

            if open_first {
                let mut tx = opener.begin().await.unwrap();
                let opened: Option<i64> = sqlx::query_scalar(OPEN)
                    .bind(member)
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
                assert_eq!(opened, Some(member), "{name}");
                let mut ending = Box::pin(sqlx::query(revoke).execute(&mut other));
                assert!(
                    tokio::time::timeout(Duration::from_millis(100), &mut ending)
                        .await
                        .is_err(),
                    "{name} did not wait"
                );
                tx.commit().await.unwrap();
                ending.await.unwrap();
            } else {
                let mut tx = other.begin().await.unwrap();
                sqlx::query(revoke).execute(&mut *tx).await.unwrap();
                let mut opening = Box::pin(
                    sqlx::query_scalar::<_, Option<i64>>(OPEN)
                        .bind(member)
                        .fetch_optional(&mut opener),
                );
                assert!(
                    tokio::time::timeout(Duration::from_millis(100), &mut opening)
                        .await
                        .is_err(),
                    "{name} was not awaited"
                );
                tx.commit().await.unwrap();
                assert_eq!(opening.await.unwrap(), grant.then_some(None), "{name}");
            }
            let (tokens, grants): (i64, i64) = sqlx::query_as(
                "SELECT (SELECT count(*) FROM fedis.issued_tokens),
                    (SELECT count(*) FROM fedis.browser_grants)",
            )
            .fetch_one(&mut f.admin)
            .await
            .unwrap();
            assert_eq!((tokens, grants), (0, grant.into()), "{name}");
        }
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn parallel_sign_ins_respect_the_limit() {
    let mut f = fixture().await;
    f.run(
        "INSERT INTO fedis.browser_sessions(digest,user_id,method,authenticated_at,idle_until,ends_at)
            SELECT sha256(name::bytea),id,'passkey',now(),now()+interval '1 minute',now()+interval '1 minute'
            FROM fedis.users, (VALUES ('one'),('two')) s(name) WHERE email='alex@one.test';
         INSERT INTO fedis.browser_grants(digest,user_id,idle_until,ends_at)
            SELECT sha256(i::text::bytea),id,now()+i*interval '1 hour',now()+interval '1 day'
            FROM fedis.users, generate_series(1,31) i WHERE email='alex@one.test'",
    )
    .await;
    const REMEMBER: &str = "SELECT fedis.remember_browser(sha256($1),NULL,sha256($1))";
    let mut first = f.runtime().await;
    let mut second = f.runtime().await;
    let mut tx = first.begin().await.unwrap();
    let remember =
        |name: &'static str| sqlx::query_scalar::<_, bool>(REMEMBER).bind(name.as_bytes());
    assert!(remember("one").fetch_one(&mut *tx).await.unwrap());
    let mut waiting = Box::pin(remember("two").fetch_one(&mut second));
    let early = tokio::time::timeout(Duration::from_millis(100), &mut waiting).await;
    tx.commit().await.unwrap();
    assert!(match early {
        Ok(result) => result.unwrap(),
        Err(_) => waiting.await.unwrap(),
    });
    assert!(
        f.check(
            "SELECT count(*)=32 AND count(*) FILTER (WHERE digest IN (sha256('one'),sha256('two')))=2
             FROM fedis.browser_grants",
        )
        .await
    );
}

#[path = "browser/access.rs"]
mod access;
#[path = "browser/audit.rs"]
mod audit;
#[path = "browser/email_domains.rs"]
mod email_domains;

#[path = "browser/settings.rs"]
mod settings;

#[path = "browser/staff.rs"]
mod staff;

#[path = "browser/team.rs"]
mod team;
