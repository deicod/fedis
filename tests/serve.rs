#![cfg(unix)]
#[allow(dead_code)]
mod support;

use fedis::database::{connect, migrate};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};
use support::Cluster;

static HTTP_PORT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const HTTP: &str = "127.0.0.1:8080";
const LIMIT: Duration = Duration::from_secs(6);

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(address: &str, domain: &str) -> Server {
    start_role(address, domain, "serve")
}

fn start_role(address: &str, domain: &str, role: &str) -> Server {
    configured(address, domain, role, &[])
}

fn configured(address: &str, domain: &str, role: &str, settings: &[(&str, &str)]) -> Server {
    Server(
        Command::new(env!("CARGO_BIN_EXE_fedis"))
            .env_clear()
            // Answers must not depend on whether somebody has built the client.
            .env("FEDIS_WEB_CLIENT", "0")
            .envs(settings.iter().copied())
            .env(
                "DATABASE_URL",
                format!("postgres://fedis_runtime:synthetic-secret@{address}/postgres"),
            )
            .env("FEDIS_DOMAIN", domain)
            .arg(role)
            .stderr(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    )
}

fn rejected(address: &str, domain: &str, expected: &str) {
    let mut server = start(address, domain);
    let deadline = Instant::now() + LIMIT;
    loop {
        assert!(TcpStream::connect(HTTP).is_err(), "unexpected listener");
        if let Some(status) = server.0.try_wait().unwrap() {
            assert_eq!(status.code(), Some(1));
            break;
        }
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(5));
    }
    let mut error = String::new();
    server
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut error)
        .unwrap();
    assert_eq!(error.trim(), expected);
    assert_eq!(server.0.stdout.take().unwrap().read(&mut [0]).unwrap(), 0);
}

fn probe(path: &str, status: u16) {
    probe_response(path, status);
}

fn probe_response(path: &str, status: u16) -> String {
    probe_instance_response(path, status, false)
}

fn probe_instance_response(path: &str, status: u16, uploads: bool) -> String {
    let start = Instant::now();
    let mut socket = TcpStream::connect(HTTP).unwrap();
    socket.set_read_timeout(Some(LIMIT)).unwrap();
    write!(
        socket,
        "GET {path} HTTP/1.1\r\nHost: hostile.test\r\n\
         Forwarded: for=192.0.2.1;host=proxy.test;proto=http\r\n\
         X-Forwarded-Host: spoofed.test\r\nX-Forwarded-Proto: http\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{path} exceeded one second"
    );
    assert!(
        response.starts_with(&format!("HTTP/1.1 {status} ")),
        "{response}"
    );
    assert!(!response.contains("synthetic-secret"));
    if matches!(path, "/api/v1/instance" | "/api/v2/instance") {
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(
            headers
                .lines()
                .any(|line| line.eq_ignore_ascii_case("content-type: application/json"))
        );
        let mut expected = match status {
            200 => serde_json::json!({
                "domain": "one.test",
                "title": "one.test",
                "description": "",
                "contact": {"email": "", "account": null}, "languages": [], "rules": [],
                "version": env!("CARGO_PKG_VERSION"),
                "registrations": {"enabled": false, "oauth": false},
                "configuration": {
                    "urls": {"streaming":"wss://one.test"},
                    "accounts": {"max_display_name_length":256,"max_note_length":4096,"max_profile_fields":4,
                                 "profile_field_name_limit":255,"profile_field_value_limit":255},
                    "statuses": {"max_characters":5000,"characters_reserved_per_url":23,
                                 "max_spoiler_characters":500,"max_media_attachments": if uploads {4} else {0}},
                    "polls": {"max_options":4,"max_characters_per_option":100,
                              "min_expiration":1,"max_expiration":2592000}
                },
                "api_versions": {}
            }),
            503 => serde_json::json!({"error": "Service unavailable"}),
            _ => panic!("unexpected instance status"),
        };
        if uploads {
            expected["configuration"]["media_attachments"] = serde_json::json!({"description_limit":1500,"supported_mime_types":["image/jpeg","image/png","audio/wav","video/x-yuv4mpeg","image/gif"],
                "image_size_limit":8388608,"image_matrix_limit":4194304,"image_max_dimension":8192,
                "audio_size_limit":8388608,"audio_duration_limit":60,
                "video_size_limit":8388608,"video_frame_rate_limit":25,"video_matrix_limit":262144,"video_duration_limit":10,"video_frame_limit":60});
        }
        if path == "/api/v1/instance" && status == 200 {
            let mut limits = expected["configuration"].take();
            limits.as_object_mut().unwrap().remove("urls");
            expected = serde_json::json!({
                "uri": "one.test", "title": "one.test", "version": env!("CARGO_PKG_VERSION"),
                "short_description": "", "description": "", "email": "",
                "contact_account": null, "languages": [], "rules": [],
                "registrations": false, "approval_required": false,
                "urls": {"streaming_api":"wss://one.test"},
                "configuration": limits
            });
            assert!(headers.contains("cache-control: no-store"));
        }
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(body).unwrap(),
            expected
        );
    }
    if path == "/health" {
        assert!(response.ends_with("\r\n\r\nOK"));
    }
    response
}

async fn exercise_outage(cluster: &Cluster, admin: &mut sqlx::PgConnection) {
    probe("/ready", 200);
    probe("/api/v2/instance", 200);
    sqlx::raw_sql("BEGIN; LOCK TABLE fedis.instance IN ACCESS EXCLUSIVE MODE")
        .execute(admin)
        .await
        .unwrap();
    let mut monitor = connect(&cluster.primary()).await.unwrap();
    let probes: Vec<_> = (0..16)
        .map(|_| std::thread::spawn(|| probe("/ready", 503)))
        .collect();
    let deadline = Instant::now() + LIMIT;
    loop {
        let (total, blocked): (i64, i64) = sqlx::query_as(
            "SELECT count(*), count(*) FILTER (WHERE wait_event_type = 'Lock')
             FROM pg_stat_activity WHERE usename = 'fedis_runtime'",
        )
        .fetch_one(&mut monitor)
        .await
        .unwrap();
        assert!(total <= 8);
        if blocked == 8 {
            break;
        }
        assert!(Instant::now() < deadline, "pool never saturated");
        sleep(Duration::from_millis(10));
    }
    probe("/health", 200);
    for handle in probes {
        handle.join().unwrap();
    }

    // Stop with requests in flight, keeping the same Fedis process and port.
    let pending = std::thread::spawn(|| probe("/ready", 503));
    sleep(Duration::from_millis(50));
    cluster.stop_primary();
    pending.join().unwrap();
    probe("/health", 200);
    probe("/ready", 503);
    probe("/api/v1/instance", 503);
    probe("/api/v2/instance", 503);

    cluster.start_primary();
    probe("/ready", 200);
    probe("/api/v2/instance", 200);
    // Keep background polling from reconnecting during either rename.
    let mut maintenance = connect(&cluster.primary().database("template1"))
        .await
        .unwrap();
    sqlx::query("ALTER DATABASE postgres ALLOW_CONNECTIONS false")
        .execute(&mut maintenance)
        .await
        .unwrap();
    cluster.restart();
    let mut maintenance = connect(&cluster.primary().database("template1"))
        .await
        .unwrap();
    sqlx::query("ALTER DATABASE postgres RENAME TO original")
        .execute(&mut maintenance)
        .await
        .unwrap();
    sqlx::query("CREATE DATABASE postgres TEMPLATE original")
        .execute(&mut maintenance)
        .await
        .unwrap();
    let mut admin = connect(&cluster.primary()).await.unwrap();
    sqlx::query("UPDATE fedis.instance SET domain = 'other.test'")
        .execute(&mut admin)
        .await
        .unwrap();
    probe("/ready", 503);
    probe("/health", 200);
    probe("/ready", 503);
    probe("/api/v2/instance", 503);

    sqlx::query("ALTER DATABASE postgres ALLOW_CONNECTIONS false")
        .execute(&mut maintenance)
        .await
        .unwrap();
    cluster.restart();
    let mut maintenance = connect(&cluster.primary().database("template1"))
        .await
        .unwrap();
    sqlx::raw_sql(
        "ALTER DATABASE postgres RENAME TO replacement;
                   ALTER DATABASE original RENAME TO postgres;
                   ALTER DATABASE postgres ALLOW_CONNECTIONS true",
    )
    .execute(&mut maintenance)
    .await
    .unwrap();
    probe("/ready", 200);
    probe("/api/v2/instance", 200);
}

fn serving(primary: &str, domain: &str) -> Server {
    wait_for_server(start(primary, domain))
}

fn wait_for_server(mut server: Server) -> Server {
    let deadline = Instant::now() + LIMIT;
    while TcpStream::connect(HTTP).is_err() {
        assert!(server.0.try_wait().unwrap().is_none());
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(10));
    }
    server
}

impl Server {
    fn terminate(&self) -> Instant {
        let start = Instant::now();
        assert!(
            Command::new("kill")
                .arg("-TERM")
                .arg(self.0.id().to_string())
                .status()
                .unwrap()
                .success()
        );
        start
    }

    async fn assert_drained(mut self, start: Instant, admin: &mut sqlx::PgConnection) {
        loop {
            let status = self.0.try_wait().unwrap();
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "shutdown exceeded deadline"
            );
            if let Some(status) = status {
                assert!(status.success(), "{status}");
                break;
            }
            sleep(Duration::from_millis(5));
        }
        assert!(TcpStream::connect(HTTP).is_err());
        let deadline = Instant::now() + LIMIT;
        while sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM pg_stat_activity WHERE usename = 'fedis_runtime')",
        )
        .fetch_one(&mut *admin)
        .await
        .unwrap()
        {
            assert!(Instant::now() < deadline, "runtime sessions still open");
            sleep(Duration::from_millis(10));
        }
    }
}

async fn drain_during_request(cluster: &Cluster, server: Server, admin: &mut sqlx::PgConnection) {
    let mut monitor = connect(&cluster.primary()).await.unwrap();
    sqlx::raw_sql("BEGIN; LOCK TABLE fedis.instance IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *admin)
        .await
        .unwrap();
    let pending = std::thread::spawn(|| probe("/api/v2/instance", 200));
    wait_for_runtime_lock(&mut monitor).await;
    let start = server.terminate();
    // The listener must close while the existing request is still in flight.
    while TcpStream::connect(HTTP).is_ok() {
        assert!(start.elapsed() < Duration::from_secs(1));
        sleep(Duration::from_millis(5));
    }
    sqlx::query("COMMIT").execute(&mut *admin).await.unwrap();
    pending.join().unwrap();
    server.assert_drained(start, admin).await;
}

async fn wait_for_runtime_lock(monitor: &mut sqlx::PgConnection) {
    let deadline = Instant::now() + LIMIT;
    while !sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT FROM pg_stat_activity
         WHERE usename = 'fedis_runtime' AND wait_event_type = 'Lock')",
    )
    .fetch_one(&mut *monitor)
    .await
    .unwrap()
    {
        assert!(Instant::now() < deadline, "request never blocked");
        sleep(Duration::from_millis(5));
    }
}

async fn provision(cluster: &Cluster) -> sqlx::PgConnection {
    let mut admin = connect(&cluster.primary()).await.unwrap();
    sqlx::raw_sql(
        "CREATE ROLE fedis_migrator LOGIN PASSWORD 'migration-secret';
         CREATE ROLE fedis_runtime LOGIN PASSWORD 'synthetic-secret';
         CREATE ROLE fedis_operator NOLOGIN;
         CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    admin
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn local_startup_and_restart() {
    let _port = HTTP_PORT.lock().await;
    drop(TcpListener::bind(HTTP).unwrap());
    let cluster = Cluster::for_binary();
    let mut admin = provision(&cluster).await;
    let primary = cluster.address(5432);
    let domain = "one.test";
    let migration = Command::new(env!("CARGO_BIN_EXE_fedis"))
        .env_clear()
        .env(
            "DATABASE_URL",
            format!("postgres://fedis_migrator:migration-secret@{primary}/postgres"),
        )
        .env("FEDIS_DOMAIN", domain)
        .arg("migrate")
        .output()
        .unwrap();
    assert!(migration.status.success());
    assert!(migration.stdout.is_empty() && migration.stderr.is_empty());

    for _ in 0..2 {
        let server = serving(&primary, domain);
        probe("/health", 200);
        probe("/ready", 200);
        probe("/api/v2/instance", 200);
        let start = server.terminate();
        server.assert_drained(start, &mut admin).await;
    }
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids VALUES (70000,'https://one.test/a'),(70001,'https://one.test/b');
         INSERT INTO fedis.accounts(id,kind,username) VALUES (70000,'local','a'),(70001,'local','b');
         INSERT INTO fedis.users(email,state) VALUES ('b@one.test','active');
         INSERT INTO fedis.account_memberships(account_id,user_id,role) SELECT 70001,id,'owner' FROM fedis.users;
         INSERT INTO fedis.local_follows(follower,followed,active) VALUES(70001,70000,true);"
    ).execute(&mut admin).await.unwrap();
    for role in ["serve", "worker"] {
        sqlx::query(
            "SELECT fedis.enqueue('home',fedis.record_post_event(fedis.insert_text_post(
            70000,100,'test','test','',false,NULL,'direct',ARRAY[70001]::bigint[],ARRAY[false])))",
        )
        .execute(&mut admin)
        .await
        .unwrap();
        sqlx::query("INSERT INTO fedis.jobs(kind,work_id) VALUES ('worker_test',1)")
            .execute(&mut admin)
            .await
            .unwrap();
        let server = start_role(&primary, domain, role);
        let deadline = Instant::now() + LIMIT;
        while sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM fedis.jobs)")
            .fetch_one(&mut admin)
            .await
            .unwrap()
        {
            assert!(Instant::now() < deadline);
            sleep(Duration::from_millis(10));
        }
        assert_eq!(
            sqlx::query("DELETE FROM fedis.home_entries WHERE account_id=70001")
                .execute(&mut admin)
                .await
                .unwrap()
                .rows_affected(),
            1
        );
        assert_eq!(TcpStream::connect(HTTP).is_ok(), role == "serve");
        let start = server.terminate();
        server.assert_drained(start, &mut admin).await;
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn validates_before_listening_and_on_each_readiness_probe() {
    let _port = HTTP_PORT.lock().await;
    drop(TcpListener::bind(HTTP).unwrap());
    let unavailable = TcpListener::bind("127.0.0.1:0").unwrap();
    rejected(
        &unavailable.local_addr().unwrap().to_string(),
        "one.test",
        "PostgreSQL startup check timed out",
    );
    let cluster = Cluster::for_binary();
    let mut admin = provision(&cluster).await;
    let primary = cluster.address(5432);
    let domain = "one.test";
    rejected(&primary, domain, "PostgreSQL schema check failed");
    migrate(&cluster.primary().username("fedis_migrator"), domain)
        .await
        .unwrap();
    rejected(
        &primary,
        "other.test",
        "FEDIS_DOMAIN does not match the stored instance domain",
    );
    let migrator = sqlx::PgPool::connect_lazy_with(cluster.primary().username("fedis_migrator"));
    assert_eq!(
        fedis::database::check(&migrator, domain).await,
        Err("serve requires the fedis_runtime role")
    );
    migrator.close().await;

    cluster.standby();
    rejected(
        &cluster.address(5433),
        domain,
        "PostgreSQL server is in recovery",
    );

    let history = || {
        sqlx::query_scalar::<_, String>(
            "SELECT row_to_json(m)::text FROM fedis._sqlx_migrations m ORDER BY version",
        )
    };
    let before = history().fetch_all(&mut admin).await.unwrap();
    let server = serving(&primary, domain);
    probe("/health", 200);
    exercise_outage(&cluster, &mut admin).await;
    let mut admin = connect(&cluster.primary()).await.unwrap();
    sqlx::query("UPDATE fedis._sqlx_migrations SET success = false")
        .execute(&mut admin)
        .await
        .unwrap();
    probe("/ready", 503);
    probe("/api/v2/instance", 503);
    sqlx::query("UPDATE fedis._sqlx_migrations SET success = true")
        .execute(&mut admin)
        .await
        .unwrap();
    probe("/ready", 200);
    probe("/api/v2/instance", 200);
    let start = server.terminate();
    server.assert_drained(start, &mut admin).await;
    let server = serving(&primary, domain);
    probe("/api/v2/instance", 200);
    drain_during_request(&cluster, server, &mut admin).await;
    let server = serving(&primary, domain);
    probe("/api/v2/instance", 200);
    let start = server.terminate();
    server.assert_drained(start, &mut admin).await;
    assert_eq!(before, history().fetch_all(&mut admin).await.unwrap());

    sqlx::query("ALTER ROLE fedis_runtime SET default_transaction_read_only = on")
        .execute(&mut admin)
        .await
        .unwrap();
    rejected(&primary, domain, "PostgreSQL transaction is read-only");
    sqlx::query("ALTER ROLE fedis_runtime RESET default_transaction_read_only")
        .execute(&mut admin)
        .await
        .unwrap();

    for change in [
        "INSERT INTO fedis._sqlx_migrations (version, description, success, checksum, execution_time)
         VALUES (9223372036854775807, 'future', true, 'future', 0)",
        "DELETE FROM fedis._sqlx_migrations WHERE version = 9223372036854775807;
         UPDATE fedis._sqlx_migrations SET success = false",
        "UPDATE fedis._sqlx_migrations SET success = true, checksum = 'changed'",
        "DELETE FROM fedis._sqlx_migrations",
    ] {
        sqlx::raw_sql(change).execute(&mut admin).await.unwrap();
        rejected(&primary, domain, "incompatible PostgreSQL migration history");
    }
}

fn post(path: &str, media: &str, body: &str) -> String {
    post_with_headers(path, media, body, "")
}

fn post_with_headers(path: &str, media: &str, body: &str, headers: &str) -> String {
    request_with_body("POST", path, media, body, headers)
}

fn request_with_body(method: &str, path: &str, media: &str, body: &str, headers: &str) -> String {
    let mut socket = TcpStream::connect(HTTP).unwrap();
    socket.set_read_timeout(Some(LIMIT)).unwrap();
    write!(socket, "{method} {path} HTTP/1.1\r\nHost: one.test\r\n{headers}Content-Type: {media}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    response
}

fn register(media: &str, body: &str, status: u16) -> serde_json::Value {
    register_at("/api/v1/apps", media, body, status)
}

fn register_at(path: &str, media: &str, body: &str, status: u16) -> serde_json::Value {
    let response = post(path, media, body);
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(
        headers.starts_with(&format!("HTTP/1.1 {status} ")),
        "{headers}"
    );
    if status == 200 {
        assert!(
            headers
                .to_ascii_lowercase()
                .contains("cache-control: no-store")
        );
    }
    assert!(!body.contains("supplied-secret"));
    serde_json::from_str(body).unwrap()
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn public_registration() {
    use serde_json::json;
    let _port = HTTP_PORT.lock().await;
    drop(TcpListener::bind(HTTP).unwrap());
    let cluster = Cluster::for_binary();
    let mut admin = provision(&cluster).await;
    migrate(&cluster.primary().username("fedis_migrator"), "one.test")
        .await
        .unwrap();
    let mut server = serving(&cluster.address(5432), "one.test");
    let media = "application/json";
    let callbacks = ["https://client.test/cb", "urn:ietf:wg:oauth:2.0:oob"];
    let mut input = json!({"client_name":"Example","redirect_uris":callbacks,"scopes":"read write",
        "client_secret":"supplied-secret","confidential":true});
    for (field, invalid) in [
        ("redirect_uris", json!([callbacks[0], "javascript:bad"])),
        ("scopes", json!("read invalid")),
    ] {
        let mut bad = input.clone();
        bad[field] = invalid;
        register(media, &bad.to_string(), 422);
    }
    input["client_name"] = json!("a".repeat(17000));
    register(media, &input.to_string(), 413);
    input["client_name"] = json!("Example");
    let form = "client_name=Example&redirect_uris=https%3A%2F%2Fclient.test%2Fcb%0D%0Aurn:ietf:wg:oauth:2.0:oob&scopes=read+write&confidential=true";
    let mut secrets = vec!["supplied-secret".to_string()];
    for app in [
        register(media, &input.to_string(), 200),
        register("application/x-www-form-urlencoded", form, 200),
    ] {
        let id: i64 = app["id"].as_str().unwrap().parse().unwrap();
        let secret = app["client_secret"].as_str().unwrap();
        assert_eq!(secret.len(), 64);
        assert!(app["client_id"].as_str().unwrap().len() == 64);
        assert!(!secrets.iter().any(|s| s == secret));
        secrets.push(secret.to_string());
        let client_id = app["client_id"].as_str().unwrap();
        let token = post(
            "/oauth/token",
            "application/x-www-form-urlencoded",
            &format!(
                "grant_type=client_credentials&client_id={client_id}&client_secret={secret}&confidential=true"
            ),
        );
        assert!(token.starts_with("HTTP/1.1 4"));
        assert!(!token.contains(secret));
        assert!(
            app == json!({"id":id.to_string(),"name":"Example","website":null,"scopes":["read","write"],
            "redirect_uris":callbacks,"redirect_uri":callbacks.join("\n"),"client_id":app["client_id"],
            "client_secret":secret,"client_secret_expires_at":0})
        );
        assert!(
            !sqlx::query_scalar::<_, bool>(
                "SELECT confidential FROM fedis.oauth_applications WHERE id=$1"
            )
            .bind(id)
            .fetch_one(&mut admin)
            .await
            .unwrap()
        );
    }
    for _ in 2..10 {
        register(media, &input.to_string(), 200);
    }
    register(media, &input.to_string(), 429);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.oauth_applications WHERE id>0")
            .fetch_one(&mut admin)
            .await
            .unwrap(),
        10
    );
    let mut stdout = server.0.stdout.take().unwrap();
    let mut stderr = server.0.stderr.take().unwrap();
    let start = server.terminate();
    server.assert_drained(start, &mut admin).await;
    let mut logs = String::new();
    stdout.read_to_string(&mut logs).unwrap();
    stderr.read_to_string(&mut logs).unwrap();
    assert!(secrets.iter().all(|secret| !logs.contains(secret)));
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn app_tokens() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use sha2::{Digest, Sha256};
    let _port = HTTP_PORT.lock().await;
    drop(TcpListener::bind(HTTP).unwrap());
    let cluster = Cluster::for_binary();
    let mut admin = provision(&cluster).await;
    migrate(&cluster.primary().username("fedis_migrator"), "one.test")
        .await
        .unwrap();
    let mut server = serving(&cluster.address(5432), "one.test");
    let app = register(
        "application/x-www-form-urlencoded",
        "client_name=Example&redirect_uris=https%3A%2F%2Fclient.test%2Fcallback&scopes=read+write",
        200,
    );
    assert!(
        app.as_object().unwrap().len() == 9
            && app.get("website") == Some(&serde_json::Value::Null)
            && app["name"] == "Example"
            && app["scopes"] == serde_json::json!(["read", "write"])
            && app["redirect_uri"] == "https://client.test/callback"
            && app["redirect_uris"] == serde_json::json!(["https://client.test/callback"])
            && app["client_secret_expires_at"] == 0
    );
    let id = app["client_id"].as_str().unwrap();
    let secret = app["client_secret"].as_str().unwrap();
    let encoded = STANDARD.encode(format!("{id}:{secret}"));
    let basic = format!("Authorization: Basic {encoded}\r\n");
    let grant = "grant_type=client_credentials";
    let form = format!("{grant}&client_id={id}&client_secret={secret}");
    let request = |body: &str, headers: &str, status: u16| {
        let response = post_with_headers(
            "/oauth/token",
            "application/x-www-form-urlencoded",
            body,
            headers,
        );
        assert!(response.starts_with(&format!("HTTP/1.1 {status} ")));
        assert!(!response.contains(secret) && !response.contains(&encoded));
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(headers.contains("cache-control: no-store"));
        let value: serde_json::Value = serde_json::from_str(body).unwrap();
        if status != 200 {
            assert!(value.as_object().unwrap().len() == 1 && value["error"].is_string());
        }
        value
    };
    let read = format!("{form}&scope=read");
    assert!(request(&read, "", 401)["error"] == "invalid_client");
    let enroll = "SELECT fedis.enroll_client($1)";
    sqlx::query(enroll)
        .bind(id)
        .execute(&mut admin)
        .await
        .unwrap();
    request(&form.replace(secret, &"0".repeat(64)), "", 401);
    request(&form.replace(id, &"0".repeat(64)), "", 401);
    request(&form, &basic, 400);
    request(&format!("{grant}&client_id={id}"), &basic, 400);
    request(grant, &basic.repeat(2), 400);
    request(grant, "Authorization: Basic broken\r\n", 401);
    request(&format!("{form}&client_secret={secret}"), "", 400);
    assert!(request(&format!("{grant}&scope=read+push"), &basic, 400)["error"] == "invalid_scope");
    // A concurrent withdrawal must block issuance, even before it commits.
    let mut withdrawal = sqlx::Connection::begin(&mut admin).await.unwrap();
    sqlx::query("SELECT fedis.withdraw_client($1)")
        .bind(id)
        .execute(&mut *withdrawal)
        .await
        .unwrap();
    request(&form, "", 503);
    withdrawal.rollback().await.unwrap();

    let verify = |resource: &str, headers: &str, status: u16| {
        let mut socket = TcpStream::connect(HTTP).unwrap();
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        write!(socket, "GET /api/v1/{resource} HTTP/1.1\r\nHost: one.test\r\n{headers}Connection: close\r\n\r\n").unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        assert!(response.starts_with(&format!("HTTP/1.1 {status} ")));
        assert!(!response.contains(id) && !response.contains(secret));
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(headers.contains("cache-control: no-store"));
        let value: serde_json::Value = serde_json::from_str(body).unwrap();
        if status != 200 {
            assert!(value.as_object().unwrap().len() == 1 && value["error"].is_string());
        }
        value
    };
    for resource in [
        "apps/verify_credentials",
        "accounts/verify_credentials",
        "preferences",
    ] {
        verify(resource, "", 401);
        verify(resource, &basic, 401);
        verify(
            resource,
            &format!("Authorization: Bearer {secret}\r\n"),
            401,
        );
    }
    let check_token = |token: &serde_json::Value, scope: &str| {
        assert!(
            token.as_object().unwrap().len() == 4
                && token["token_type"] == "Bearer"
                && token["scope"] == scope
                && token["created_at"].is_i64()
        );
    };
    let expected_app = serde_json::json!({"id":app["id"], "name":"Example", "website": null});
    let mut sensitive = vec![secret.to_string(), encoded.clone()];
    for (body, headers, scope, generation) in [
        (form.clone(), "", "read", 0_i64),
        (
            format!("{grant}&scope=write+read"),
            basic.as_str(),
            "write read",
            1,
        ),
    ] {
        let token = request(&body, headers, 200);
        let bearer = token["access_token"].as_str().unwrap();
        assert!(bearer.len() == 64 && !sensitive.iter().any(|s| s == bearer));
        sensitive.push(bearer.to_string());
        check_token(&token, scope);
        let stored: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM fedis.app_tokens t WHERE token_digest=$1
             AND application_id=$2 AND grant_generation=$3 AND scopes=$4)",
        )
        .bind(Sha256::digest(bearer.as_bytes()).as_slice())
        .bind(app["id"].as_str().unwrap().parse::<i64>().unwrap())
        .bind(generation)
        .bind(scope.split(' ').collect::<Vec<_>>())
        .fetch_one(&mut admin)
        .await
        .unwrap();
        assert!(stored);
        let auth = format!("Authorization: Bearer {bearer}\r\n");
        assert!(verify("apps/verify_credentials", &auth, 200) == expected_app);
        verify("accounts/verify_credentials", &auth, 422);
        verify("preferences", &auth, 422);
        verify("apps/verify_credentials", &auth.repeat(2), 401);
        sqlx::query("SELECT fedis.withdraw_client($1)")
            .bind(id)
            .execute(&mut admin)
            .await
            .unwrap();
        verify("apps/verify_credentials", &auth, 401);
        request(&form, "", 401);
        sqlx::query(enroll)
            .bind(id)
            .execute(&mut admin)
            .await
            .unwrap();
        verify("apps/verify_credentials", &auth, 401);
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.app_tokens")
            .fetch_one(&mut admin)
            .await
            .unwrap(),
        2
    );
    let other = register(
        "application/json",
        r#"{"client_name":"Other","redirect_uris":"https://other.test/cb"}"#,
        200,
    );
    let other_id = other["client_id"].as_str().unwrap();
    let other_secret = other["client_secret"].as_str().unwrap();
    sensitive.push(other_secret.to_string());
    sqlx::query(enroll)
        .bind(other_id)
        .execute(&mut admin)
        .await
        .unwrap();

    let issue = || {
        let token = request(&read, "", 200);
        check_token(&token, "read");
        token["access_token"].as_str().unwrap().to_string()
    };
    let target = issue();
    let sibling = issue();
    sensitive.extend([target.clone(), sibling.clone()]);
    let auth = format!("Authorization: Bearer {target}\r\n");
    let sibling_auth = format!("Authorization: Bearer {sibling}\r\n");
    let revoke = |body: &str, headers: &str, status: u16| {
        let response = post_with_headers(
            "/oauth/revoke",
            "application/x-www-form-urlencoded",
            body,
            headers,
        );
        assert!(response.starts_with(&format!("HTTP/1.1 {status} ")));
        assert!(sensitive.iter().all(|secret| !response.contains(secret)));
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(headers.contains("cache-control: no-store"));
        if status == 200 {
            assert!(body == "{}");
        }
    };
    let owner = format!("client_id={id}&client_secret={secret}");
    let payload = format!("{owner}&token={target}");
    assert!(verify("apps/verify_credentials", &auth, 200) == expected_app);
    verify("accounts/verify_credentials", &auth, 422);
    revoke(&owner, "", 400);
    revoke(&format!("{payload}&token={sibling}"), "", 400);
    revoke(&payload.replace(secret, other_secret), "", 401);
    revoke(
        &format!("client_id={other_id}&client_secret={other_secret}&token={target}"),
        "",
        200,
    );
    verify("apps/verify_credentials", &auth, 200);
    for _ in 0..2 {
        revoke(&payload, "", 200);
        verify("apps/verify_credentials", &auth, 401);
        verify("apps/verify_credentials", &sibling_auth, 200);
    }
    let mut stdout = server.0.stdout.take().unwrap();
    let mut stderr = server.0.stderr.take().unwrap();
    let start = server.terminate();
    server.assert_drained(start, &mut admin).await;
    let mut logs = String::new();
    stdout.read_to_string(&mut logs).unwrap();
    stderr.read_to_string(&mut logs).unwrap();
    assert!(sensitive.iter().all(|secret| !logs.contains(secret)));

    let restarted = serving(&cluster.address(5432), "one.test");
    verify("apps/verify_credentials", &auth, 401);
    verify("apps/verify_credentials", &sibling_auth, 200);
    revoke(&format!("token={sibling}"), &basic, 200);
    verify("apps/verify_credentials", &sibling_auth, 401);
    let start = restarted.terminate();
    restarted.assert_drained(start, &mut admin).await;
}

fn metadata() -> serde_json::Value {
    let mut socket = TcpStream::connect(HTTP).unwrap();
    socket.set_read_timeout(Some(LIMIT)).unwrap();
    write!(
        socket,
        "GET /.well-known/oauth-authorization-server HTTP/1.1\r\nHost: invalid host\r\n\
        Forwarded: host=proxy.test;proto=http\r\nX-Forwarded-Host: evil.test\r\n\
        X-Forwarded-Proto: http\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("HTTP/1.1 200 "), "{headers}");
    assert!(headers.contains("content-type: application/json"));
    let data: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(
        data,
        serde_json::json!({
            "issuer":"https://one.test/",
            "app_registration_endpoint":"https://one.test/api/v1/apps",
            "authorization_endpoint":"https://one.test/oauth/authorize",
            "token_endpoint":"https://one.test/oauth/token",
            "userinfo_endpoint":"https://one.test/oauth/userinfo",
            "revocation_endpoint":"https://one.test/oauth/revoke",
            "response_types_supported":["code"],
            "response_modes_supported":["query"],
            "grant_types_supported":["authorization_code","client_credentials"],
            "token_endpoint_auth_methods_supported":["client_secret_basic","client_secret_post"],
            "code_challenge_methods_supported":["S256"],
            "prompt_values_supported":["login"],
            "scopes_supported":["read","read:accounts","read:follows","read:blocks","read:mutes","read:statuses","read:search","read:filters","read:notifications","write:notifications","profile","write:accounts","write:statuses","write:follows","write:blocks","write:mutes","write:media","write:reports","write","follow"]
        })
    );
    data
}

fn authorize_at(path: &str, query: &str, cookie: &str, status: u16) -> (String, serde_json::Value) {
    let mut socket = TcpStream::connect(HTTP).unwrap();
    socket.set_read_timeout(Some(LIMIT)).unwrap();
    write!(socket,"GET {path}?{query} HTTP/1.1\r\nHost: one.test\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n").unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(
        headers.starts_with(&format!("HTTP/1.1 {status} ")),
        "{headers} {body}"
    );
    assert!(!headers.to_ascii_lowercase().contains("location:"));
    assert!(headers.contains("cache-control: no-store"));
    assert!(!body.contains("tab-"));
    let cookie = headers
        .lines()
        .find_map(|line| line.strip_prefix("set-cookie: "))
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap();
    (cookie.to_owned(), serde_json::from_str(body).unwrap())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn authorization_tabs() {
    use sha2::{Digest, Sha256};
    let _port = HTTP_PORT.lock().await;
    let cluster = Cluster::for_binary();
    let mut admin = provision(&cluster).await;
    migrate(&cluster.primary().username("fedis_migrator"), "one.test")
        .await
        .unwrap();
    let server = serving(&cluster.address(5432), "one.test");
    let data = metadata();
    check_discovery(false);
    // Route the configured HTTPS origin to our isolated loopback listener.
    let path = |key: &str| {
        data[key]
            .as_str()
            .unwrap()
            .strip_prefix("https://one.test")
            .unwrap()
    };
    let authorize = |query: &str, cookie: &str, status| {
        authorize_at(path("authorization_endpoint"), query, cookie, status)
    };
    let app = |callback: &str| {
        let body = serde_json::json!({
            "client_name":"demo", "redirect_uris":callback, "scopes":"read profile read:accounts write:accounts push admin:read:reports"
        });
        let registration = register_at(
            path("app_registration_endpoint"),
            "application/json",
            &body.to_string(),
            200,
        );
        (
            registration["client_id"].as_str().unwrap().to_owned(),
            registration["client_secret"].as_str().unwrap().to_owned(),
        )
    };
    let (a, ref secret) = app("https://a.test/end");
    let (b, ref other_secret) = app("urn:ietf:wg:oauth:2.0:oob");
    let base = format!(
        "response_type=code&response_mode=query&client_id={a}&redirect_uri=https://a.test/end"
    );
    let other = format!("response_type=code&client_id={b}&redirect_uri=urn:ietf:wg:oauth:2.0:oob");
    let challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
    let pkce = format!(
        "&code_challenge={challenge}&code_challenge_method={}",
        data["code_challenge_methods_supported"][0]
            .as_str()
            .unwrap()
    );
    for invalid in [
        base.clone(),
        other.clone(),
        format!("{base}&code_challenge={challenge}"),
        format!("{base}&code_challenge_method=S256"),
        format!("{base}{}", pkce.replace("S256", "plain")),
        format!("{base}{}", pkce.replace("cM", "cN")),
        format!("{base}{}", pkce.replace(challenge, "short")),
        format!("{base}/{pkce}"),
        format!("{}{pkce}", base.replace("a.test", "A.test")),
        format!("{base}{pkce}&prompt=create"),
        format!("{base}{pkce}&invite_code=x"),
        format!("{base}{pkce}&state=1&st%61te=2"),
        format!("{base}{pkce}&state=%ff"),
        format!("{}{pkce}", base.replace("=code", "=token")),
    ] {
        let (cookie, error) = authorize(&invalid, "", 400);
        assert!(cookie.is_empty());
        assert_eq!(error["error"], "invalid_request");
    }
    assert_eq!(
        authorize(&format!("{base}{pkce}&scope=write"), "", 400).1["error"],
        "invalid_scope"
    );
    let (cookie, first) = authorize(
        &format!("{base}{pkce}&state=tab-%2B%26&prompt=login&scope=profile"),
        "",
        200,
    );
    let (set, second) = authorize(
        &format!("{other}{pkce}&state=tab-2&force_login=true"),
        &cookie,
        200,
    );
    assert!(set.is_empty());
    assert_ne!(first, second);
    let id = cookie.strip_prefix("__Host-fedis=").unwrap();
    let user = sqlx::query_scalar(
        "INSERT INTO fedis.users(email,state) VALUES ('jo@one.test','active') RETURNING id",
    )
    .fetch_one(&mut admin)
    .await
    .unwrap();
    let next = fedis::session::authenticate(
        &mut admin,
        id,
        user,
        fedis::session::Authentication::VerifiedPasskey,
    )
    .await
    .unwrap()
    .unwrap();
    for (response, client, state, display, scope, callback) in [
        (
            &first,
            a.clone(),
            "tab-+&",
            false,
            "profile",
            "https://a.test/end",
        ),
        (
            &second,
            b.clone(),
            "tab-2",
            true,
            "read",
            "urn:ietf:wg:oauth:2.0:oob",
        ),
    ] {
        let valid: bool = sqlx::query_scalar(
            "SELECT client_id=$1 AND p.state=$2 AND p.display_only=$3
                AND p.scopes=ARRAY[$4::text] AND p.callback=$5 AND p.require_login
                AND p.session_digest=$6 AND p.s256=$7 AND p.expires_at>clock_timestamp()
             FROM fedis.pending_authorizations p
             JOIN fedis.oauth_applications a ON p.application_id=a.id
             WHERE p.digest=$8",
        )
        .bind(client)
        .bind(state)
        .bind(display)
        .bind(scope)
        .bind(callback)
        .bind(Sha256::digest(&next).as_slice())
        .bind(
            base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, challenge)
                .unwrap(),
        )
        .bind(Sha256::digest(response["interaction"].as_str().unwrap()).as_slice())
        .fetch_one(&mut admin)
        .await
        .unwrap();
        assert!(valid);
    }
    let live = format!("__Host-fedis={next}");
    let show = |handle: &str, cookie: &str| {
        let mut socket = TcpStream::connect(HTTP).unwrap();
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        write!(socket,"GET /oauth/consent/{handle} HTTP/1.1\r\nHost: one.test\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n").unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        response
    };
    let decide = |handle: &str, body: &str| {
        post_with_headers(
            &format!("/oauth/consent/{handle}"),
            "application/x-www-form-urlencoded",
            body,
            &format!("Cookie: {live}\r\nOrigin: https://one.test\r\n"),
        )
    };
    let first = first["interaction"].as_str().unwrap();
    let second = second["interaction"].as_str().unwrap();
    let (_, forced) = authorize(&format!("{base}{pkce}&prompt=login"), &live, 200);
    let forced = forced["interaction"].as_str().unwrap();
    let page = show(forced, &live);
    assert!(
        page.contains("Sign in again") && !page.contains("membership"),
        "{page}"
    );
    let profile: i64 = sqlx::query_scalar("SELECT fedis.provision_owner('sam@one.test','sam',$1)")
        .bind(vec![1u8; 32])
        .fetch_one(&mut admin)
        .await
        .unwrap();
    let member: i64 = sqlx::query_scalar(
        "INSERT INTO fedis.account_memberships(user_id,account_id,role)
        SELECT $1,account_id,'editor' FROM fedis.account_memberships WHERE user_id=$2 RETURNING id",
    )
    .bind(user)
    .bind(profile)
    .fetch_one(&mut admin)
    .await
    .unwrap();
    let page = show(first, &live);
    assert!(page.contains("@sam") && page.contains("profile"), "{page}");
    // The page has the client's styles and works without scripts.
    let policy = page
        .lines()
        .find_map(|line| line.strip_prefix("content-security-policy: "))
        .unwrap();
    assert!(policy.starts_with("default-src 'none'; style-src 'self'; font-src 'self';"));
    assert!(!policy.contains("script") && !page.contains("<script"));
    assert!(page.contains(r#"<link rel="stylesheet" href="/pages.css">"#));
    let csrf = page
        .split_once("name=\"csrf\" value=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    let approval = format!("csrf={csrf}&membership={member}&decision=approve");
    for origin in ["", "Origin: null\r\n", "Origin: https://other.test\r\n"] {
        let response = post_with_headers(
            &format!("/oauth/consent/{first}"),
            "application/x-www-form-urlencoded",
            &approval,
            &format!("Cookie: {live}\r\n{origin}"),
        );
        assert!(response.starts_with("HTTP/1.1 403"));
        assert!(!response.contains("location:"));
    }
    for (handle, body) in [
        (first, approval.replace(csrf, "bad")),
        (first, format!("{approval}&scope=write")),
        (
            first,
            approval.replace(&format!("membership={member}"), "membership=1"),
        ),
        (forced, approval.clone()),
    ] {
        assert!(decide(handle, &body).starts_with("HTTP/1.1 403"));
    }
    let approved = decide(first, &approval);
    assert!(approved.starts_with("HTTP/1.1 303"), "{approved}");
    let code = approved
        .split_once("location: https://a.test/end?code=")
        .unwrap()
        .1
        .split_once("&state=tab-%2B%26\r\n")
        .unwrap()
        .0;
    assert_eq!(code.len(), 64);
    assert!(decide(first, &approval).starts_with("HTTP/1.1 403"));
    let denied = decide(second, &format!("csrf={csrf}&decision=deny"));
    assert!(
        denied.contains("access_denied")
            && denied.contains("tab-2")
            && !denied.contains("location:")
    );
    assert!(decide(second, &approval).starts_with("HTTP/1.1 403"));
    assert!(sqlx::query_scalar::<_,bool>("SELECT count(*)=1 AND bool_and(c.digest=$1 AND c.membership_id=$2 AND a.client_id=$3 AND c.callback='https://a.test/end' AND c.scopes=ARRAY['profile'] AND c.s256=$4 AND c.expires_at BETWEEN clock_timestamp() AND clock_timestamp()+interval '1 minute') FROM fedis.authorization_codes c JOIN fedis.oauth_applications a ON c.application_id=a.id")
        .bind(Sha256::digest(code).as_slice()).bind(member).bind(&a)
        .bind(base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, challenge).unwrap())
        .fetch_one(&mut admin).await.unwrap());
    let approve = |scope: &str, approval: &str| {
        let (_, pending) = authorize(&format!("{base}{pkce}&scope={scope}"), &live, 200);
        let response = decide(pending["interaction"].as_str().unwrap(), approval);
        response
            .split_once("location: https://a.test/end?code=")
            .unwrap()
            .1
            .split_once("\r\n")
            .unwrap()
            .0
            .to_owned()
    };
    let approve_again = || approve("profile", &approval);
    let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    let exchange = |code: &str| {
        format!(
            "grant_type=authorization_code&client_id={a}&client_secret={secret}&redirect_uri=https://a.test/end&code={code}&scope=read+write&code_verifier={verifier}"
        )
    };
    let send = |body: &str| {
        post(
            path("token_endpoint"),
            "application/x-www-form-urlencoded",
            body,
        )
    };
    let invalid = |body: &str| {
        let response = send(body);
        assert!(
            response.starts_with("HTTP/1.1 400") && response.contains("invalid_grant"),
            "{response}"
        );
    };
    let body = exchange(code);
    let wrong = body.replace(verifier, &"x".repeat(43));
    invalid(&wrong);
    invalid(&body.replace(&format!("&code_verifier={verifier}"), ""));
    invalid(&body.replace("a.test", "A.test"));
    invalid(&body.replace(&a, &b).replace(secret, other_secret));
    // Fail the INSERT after DELETE, then retry the very same code.
    sqlx::query("ALTER TABLE fedis.issued_tokens ADD CONSTRAINT fail_insert CHECK(false)")
        .execute(&mut admin)
        .await
        .unwrap();
    assert!(send(&body).starts_with("HTTP/1.1 503"));
    sqlx::query("ALTER TABLE fedis.issued_tokens DROP CONSTRAINT fail_insert")
        .execute(&mut admin)
        .await
        .unwrap();
    let result = send(&body);
    assert!(result.starts_with("HTTP/1.1 200"), "{result}");
    let value: serde_json::Value =
        serde_json::from_str(result.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(value["scope"], "profile");
    let token = value["access_token"].as_str().unwrap();
    invalid(&wrong);
    invalid(&body.replace(secret, other_secret).replace(&a, &b));
    let expired = approve_again();
    sqlx::query(
        "UPDATE fedis.authorization_codes SET expires_at=clock_timestamp() WHERE digest=$1",
    )
    .bind(Sha256::digest(&expired).as_slice())
    .execute(&mut admin)
    .await
    .unwrap();
    invalid(&exchange(&expired));

    let retry = exchange(&approve_again());
    std::thread::scope(|s| {
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
        let requests: Vec<_> = (0..4)
            .map(|_| {
                let start = barrier.clone();
                let retry = &retry;
                s.spawn(move || {
                    start.wait();
                    send(retry)
                })
            })
            .collect();
        let results: Vec<_> = requests.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(
            results
                .iter()
                .filter(|r| r.starts_with("HTTP/1.1 200"))
                .count(),
            1
        );
        assert_eq!(
            results
                .iter()
                .filter(|r| r.contains("invalid_grant"))
                .count(),
            3
        );
    });
    // Verified replay revoked only the competing grant.
    assert!(sqlx::query_scalar::<_,bool>("SELECT count(*)=1 AND bool_and(token_digest=$1 AND membership_id=$2 AND scopes=ARRAY['profile']) FROM fedis.user_tokens")
        .bind(Sha256::digest(token).as_slice()).bind(member).fetch_one(&mut admin).await.unwrap());
    // A second browser approval must not retarget the first bearer.
    let pat_owner: i64 =
        sqlx::query_scalar("SELECT fedis.provision_owner('pat@one.test','pat',$1)")
            .bind(vec![3u8; 32])
            .fetch_one(&mut admin)
            .await
            .unwrap();
    let pat: i64 = sqlx::query_scalar(
        "INSERT INTO fedis.account_memberships(user_id,account_id,role)
         SELECT $1,account_id,'editor' FROM fedis.account_memberships WHERE user_id=$2 RETURNING id"
    ).bind(user).bind(pat_owner).fetch_one(&mut admin).await.unwrap();
    let verify = |method: &str, path: &str, bearer: &str, status: u16| {
        let mut socket = TcpStream::connect(HTTP).unwrap();
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        write!(socket,"{method} {path} HTTP/1.1\r\nHost: one.test\r\nAuthorization: Bearer {bearer}\r\nCookie: {live}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(
            headers.starts_with(&format!("HTTP/1.1 {status} ")),
            "{headers} {body}"
        );
        assert!(headers.contains("cache-control: no-store"));
        serde_json::from_str::<serde_json::Value>(body).unwrap()
    };
    let account = "/api/v1/accounts/verify_credentials";
    let info = path("userinfo_endpoint");

    // Elk's server exchanges JSON after consent, with or without a scope hint.
    let callback = "https://elk.test/api/one.test/oauth/https%3A%2F%2Felk.test";
    let scopes = "read write follow push";
    let register_elk = || {
        let body = serde_json::json!({
            "client_name":"Elk", "website":"https://elk.test",
            "redirect_uris":callback, "scopes":scopes
        });
        register("application/json", &body.to_string(), 200)
    };
    let registration = register_elk();
    let elk = registration["client_id"].as_str().unwrap();
    let elk_secret = &registration["client_secret"];
    let encoded = url::form_urlencoded::byte_serialize(callback.as_bytes()).collect::<String>();
    let query = format!(
        "response_type=code&client_id={elk}&redirect_uri={encoded}&scope=read+write+follow+push"
    );
    let consent = |challenge: &str| {
        let (_, pending) = authorize(&format!("{query}{challenge}"), &live, 200);
        let response = decide(pending["interaction"].as_str().unwrap(), &approval);
        let code = response
            .split_once(&format!("location: {callback}?code="))
            .unwrap()
            .1
            .split_once("\r\n")
            .unwrap()
            .0;
        serde_json::json!({
            "grant_type":"authorization_code", "client_id":elk, "client_secret":elk_secret,
            "redirect_uri":callback, "code":code
        })
    };
    let redeem = |body: &serde_json::Value, status| {
        register_at(
            path("token_endpoint"),
            "application/json",
            &body.to_string(),
            status,
        )
    };
    let rejected = |body: &serde_json::Value| {
        assert_eq!(redeem(body, 400)["error"], "invalid_grant");
    };
    for enrolled in [false, true] {
        if enrolled {
            sqlx::query("SELECT fedis.enroll_client($1)")
                .bind(elk)
                .execute(&mut admin)
                .await
                .unwrap();
        } else {
            assert_eq!(authorize(&query, &live, 400).1["error"], "invalid_request");
        }
        let mut grant = consent(&pkce);
        rejected(&grant);
        grant["code_verifier"] = "x".repeat(43).into();
        rejected(&grant);
        grant["code_verifier"] = verifier.into();
        let issued = redeem(&grant, 200);
        assert_eq!(issued["scope"], scopes);
        rejected(&grant);
    }
    for scope in [Some(scopes), None, Some("read admin:read:reports")] {
        let mut grant = consent("");
        if let Some(scope) = scope {
            grant["scope"] = scope.into();
        }
        let mut changed = grant.clone();
        changed["redirect_uri"] = format!("{callback}/").into();
        rejected(&changed);
        let issued = redeem(&grant, 200);
        assert_eq!(issued["scope"], scopes);
        let bearer = issued["access_token"].as_str().unwrap();
        verify("GET", account, bearer, 200);
        rejected(&grant);
        verify("GET", account, bearer, 401);
        verify("GET", "/api/v1/preferences", bearer, 401);
    }
    let pending = consent("");
    sqlx::query("SELECT fedis.withdraw_client($1)")
        .bind(elk)
        .execute(&mut admin)
        .await
        .unwrap();
    rejected(&pending);
    assert_eq!(authorize(&query, &live, 400).1["error"], "invalid_request");
    sqlx::query("SELECT fedis.enroll_client($1)")
        .bind(elk)
        .execute(&mut admin)
        .await
        .unwrap();
    rejected(&pending);
    let replacement = register_elk();
    assert_eq!(
        authorize(
            &query.replace(elk, replacement["client_id"].as_str().unwrap()),
            &live,
            400
        )
        .1["error"],
        "invalid_request"
    );

    for (scope, status) in [
        ("read", 200),
        ("read:accounts", 200),
        ("write:accounts", 403),
        ("push", 403),
    ] {
        let code = approve(
            scope,
            &format!("csrf={csrf}&membership={pat}&decision=approve"),
        );
        let response = send(&exchange(&code));
        let grant: serde_json::Value =
            serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
        let bearer = grant["access_token"].as_str().unwrap();
        let identity = verify("GET", account, bearer, status);
        if status == 200 {
            assert_eq!(identity["username"], "pat");
        }
        verify("GET", info, bearer, 403);
    }
    let sam: i64 =
        sqlx::query_scalar("SELECT account_id FROM fedis.account_memberships WHERE id=$1")
            .bind(member)
            .fetch_one(&mut admin)
            .await
            .unwrap();
    sqlx::query("UPDATE fedis.accounts SET username='sam2', display_name='Sam', bio='<sam & co>' WHERE id=$1")
        .bind(sam)
        .execute(&mut admin)
        .await
        .unwrap();
    verify("GET", "/api/v1/preferences", token, 403);
    let identity = verify("GET", account, token, 200);
    assert_eq!(identity["id"], sam.to_string());
    assert_eq!(identity["acct"], "sam2");
    assert_eq!(identity["username"], "sam2");
    assert_eq!(identity["uri"], "https://one.test/users/sam");
    assert_eq!(identity["url"], "https://one.test/@sam2");
    assert_eq!(identity["display_name"], "Sam");
    assert_eq!(identity["note"], "&lt;sam &amp; co&gt;");
    assert_eq!(identity["source"]["note"], "<sam & co>");
    for key in ["avatar", "avatar_static", "header", "header_static"] {
        assert!(identity[key].is_string());
    }
    let created = time::OffsetDateTime::parse(
        identity["created_at"].as_str().unwrap(),
        &time::format_description::well_known::Rfc3339,
    )
    .unwrap();
    assert_eq!(
        created.unix_timestamp_nanos() / 1_000_000,
        i128::from(sam >> 16)
    );
    for method in ["GET", "POST"] {
        assert_eq!(
            verify(method, info, token, 200),
            serde_json::json!({
                "iss":"https://one.test/","sub":"https://one.test/users/sam",
                "preferred_username":"sam2","profile":"https://one.test/@sam2"
            })
        );
    }
    assert_eq!(
        verify("GET", "/api/v1/apps/verify_credentials", token, 200)["name"],
        "demo"
    );
    sqlx::query("UPDATE fedis.accounts SET suspended=true WHERE id=$1")
        .bind(sam)
        .execute(&mut admin)
        .await
        .unwrap();
    verify("GET", account, token, 401);
    sqlx::query("UPDATE fedis.accounts SET suspended=false WHERE id=$1")
        .bind(sam)
        .execute(&mut admin)
        .await
        .unwrap();
    verify("GET", account, token, 200);
    let pat_response = send(&exchange(&approve(
        "profile",
        &format!("csrf={csrf}&membership={pat}&decision=approve"),
    )));
    let pat_grant: serde_json::Value =
        serde_json::from_str(pat_response.split_once("\r\n\r\n").unwrap().1).unwrap();
    let pat_token = pat_grant["access_token"].as_str().unwrap();

    let issue_device = || {
        let response = send(&exchange(&approve_again()));
        let grant: serde_json::Value =
            serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
        grant["access_token"].as_str().unwrap().to_owned()
    };
    let device = issue_device();
    for (client, password, expected) in [
        (&b, other_secret, 200),
        (&a, secret, 401),
        (&a, secret, 401),
    ] {
        let response = post(
            path("revocation_endpoint"),
            "application/x-www-form-urlencoded",
            &format!("client_id={client}&client_secret={password}&token={device}"),
        );
        assert!(response.starts_with("HTTP/1.1 200"));
        verify("GET", account, &device, expected);
        verify("GET", account, token, 200);
    }

    // A concurrent read may see the pre-commit state. Exchange must wait
    // for the permission edit and cannot issue a surviving grant.
    let mut monitor = connect(&cluster.primary()).await.unwrap();
    let pending = exchange(&approve_again());
    sqlx::query("BEGIN").execute(&mut admin).await.unwrap();
    sqlx::query("INSERT INTO fedis.membership_permissions VALUES ($1,'edit_profile',false)")
        .bind(member)
        .execute(&mut admin)
        .await
        .unwrap();
    let waiting = tokio::task::spawn_blocking(move || {
        post(
            "/oauth/token",
            "application/x-www-form-urlencoded",
            &pending,
        )
    });
    wait_for_runtime_lock(&mut monitor).await;
    verify("GET", account, token, 200);
    sqlx::query("COMMIT").execute(&mut admin).await.unwrap();
    assert!(waiting.await.unwrap().contains("invalid_grant"));
    verify("GET", account, token, 401);
    verify("GET", account, pat_token, 200);

    let role_device = issue_device();
    let before_change = exchange(&approve_again());
    sqlx::query("UPDATE fedis.account_memberships SET role='manager' WHERE id=$1")
        .bind(member)
        .execute(&mut admin)
        .await
        .unwrap();
    invalid(&before_change);
    verify("GET", account, &role_device, 401);
    // A login that predates appointment cannot mint an admin code.
    sqlx::query("SELECT fedis.set_staff($1,$2,ARRAY['read_report'],ARRAY['65537'])")
        .bind(user)
        .bind(member)
        .execute(&mut admin)
        .await
        .unwrap();
    let (_, staff) = authorize(
        &format!("{base}{pkce}&scope=admin:read:reports"),
        &live,
        200,
    );
    let staff = staff["interaction"].as_str().unwrap();
    assert!(decide(staff, &approval).starts_with("HTTP/1.1 403"));
    sqlx::query(
        "UPDATE fedis.browser_sessions SET authenticated_at=clock_timestamp() WHERE user_id=$1",
    )
    .bind(user)
    .execute(&mut admin)
    .await
    .unwrap();
    assert!(decide(staff, &approval).contains("location: https://a.test/end?code="));

    let removed_device = issue_device();
    let stale = exchange(&approve_again());
    let (_, removed) = authorize(&format!("{base}{pkce}"), &live, 200);
    let removed = removed["interaction"].as_str().unwrap();
    assert!(show(removed, &live).contains("@sam"));
    sqlx::query("DELETE FROM fedis.account_memberships WHERE id=$1")
        .bind(member)
        .execute(&mut admin)
        .await
        .unwrap();
    invalid(&stale);
    verify("GET", account, &removed_device, 401);
    assert!(decide(removed, &approval).starts_with("HTTP/1.1 403"));
    let denied = decide(removed, &format!("csrf={csrf}&decision=deny"));
    assert!(denied.contains("location: https://a.test/end?error=access_denied\r\n"));
    sqlx::query("SELECT fedis.logout($1)")
        .bind(Sha256::digest(next).as_slice())
        .execute(&mut admin)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.pending_authorizations")
            .fetch_one(&mut admin)
            .await
            .unwrap(),
        0
    );
    sqlx::query("SELECT fedis.enroll_client($1)")
        .bind(b)
        .execute(&mut admin)
        .await
        .unwrap();
    assert_eq!(
        verify("GET", info, pat_token, 200)["sub"],
        "https://one.test/users/pat"
    );
    sqlx::query("SELECT fedis.disable_user($1)")
        .bind(user)
        .execute(&mut admin)
        .await
        .unwrap();
    verify("GET", info, pat_token, 401);
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT NOT EXISTS (SELECT FROM fedis.user_tokens)")
            .fetch_one(&mut admin)
            .await
            .unwrap()
    );
    let (fresh, _) = authorize(&other, "", 200);
    for _ in 1..16 {
        authorize(&other, &fresh, 200);
    }
    authorize(&other, &fresh, 429);
    sqlx::query("UPDATE fedis.pending_authorizations SET expires_at=clock_timestamp()")
        .execute(&mut admin)
        .await
        .unwrap();
    authorize(&other, &fresh, 200);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT count(*)=1 AND bool_and(s256 IS NULL AND NOT require_login)
         FROM fedis.pending_authorizations"
        )
        .fetch_one(&mut admin)
        .await
        .unwrap()
    );
    let start = server.terminate();
    server.assert_drained(start, &mut admin).await;
}

async fn local_accounts() -> (Cluster, Server, sqlx::PgConnection, [i64; 3]) {
    use sha2::{Digest, Sha256};
    let cluster = Cluster::for_binary();
    let mut admin = provision(&cluster).await;
    migrate(&cluster.primary().username("fedis_migrator"), "one.test")
        .await
        .unwrap();
    let _server = serving(&cluster.address(5432), "one.test");
    register(
        "application/json",
        r#"{"client_name":"demo","redirect_uris":"https://a.test/end","scopes":"read read:accounts read:follows read:blocks read:mutes read:statuses read:search read:filters read:notifications write:notifications write follow write:follows write:blocks write:mutes write:media write:reports write:accounts write:statuses"}"#,
        200,
    );
    let mut ids = vec![];
    for name in ["alice", "bob", "carol"] {
        let user: i64 = sqlx::query_scalar("SELECT fedis.provision_owner($1,$2,$3)")
            .bind(format!("{name}@one.test"))
            .bind(name)
            .bind(Sha256::digest(name).as_slice())
            .fetch_one(&mut admin)
            .await
            .unwrap();
        ids.push(
            sqlx::query_scalar::<_, i64>(
                "SELECT account_id FROM fedis.account_memberships WHERE user_id=$1",
            )
            .bind(user)
            .fetch_one(&mut admin)
            .await
            .unwrap(),
        );
    }
    let [alice, bob, carol] = ids[..] else {
        unreachable!()
    };
    sqlx::query(
        "UPDATE fedis.users SET state='active', handoff_digest=NULL, handoff_expires_at=NULL",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    sqlx::query("UPDATE fedis.accounts SET locked=true WHERE id=$1")
        .bind(alice)
        .execute(&mut admin)
        .await
        .unwrap();
    (cluster, _server, admin, [alice, bob, carol])
}
async fn grant(admin: &mut sqlx::PgConnection, account: i64, key: u8, scope: &str) {
    use sha2::{Digest, Sha256};
    sqlx::query("INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
            SELECT $1,$2,m.id,a.id,a.grant_generation,'https://a.test/end',ARRAY[$3::text]
            FROM fedis.account_memberships m JOIN fedis.oauth_applications a ON a.id>0 WHERE m.account_id=$4")
            .bind(Sha256::digest(format!("{key:064x}")).as_slice()).bind(vec![key;32]).bind(scope).bind(account).execute(admin).await.unwrap();
}
// Keep publication and cancellation assertions independent of worker polling.
async fn defer_home(admin: &mut sqlx::PgConnection) {
    sqlx::raw_sql(
        "CREATE FUNCTION public.defer_home() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN NEW.run_at := now()+interval '1 day'; RETURN NEW; END $$;
        CREATE TRIGGER defer_home BEFORE INSERT ON fedis.jobs FOR EACH ROW
        WHEN (NEW.kind IN ('home','notifications')) EXECUTE FUNCTION public.defer_home()",
    )
    .execute(admin)
    .await
    .unwrap();
}

fn check_discovery(uploads: bool) -> serde_json::Value {
    probe_instance_response("/api/v1/instance", 200, uploads);
    let response = probe_instance_response("/api/v2/instance", 200, uploads);
    let instance: serde_json::Value =
        serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
    let configuration = instance["configuration"].clone();
    for (agent, expected) in [
        ("MastodonAndroid/2.13.8", serde_json::json!({"mastodon":3})),
        ("OtherMastodonAndroid/1", serde_json::json!({})),
    ] {
        let mut socket = TcpStream::connect(HTTP).unwrap();
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        write!(socket, "GET /api/v2/instance HTTP/1.1\r\nHost: one.test\r\nUser-Agent: {agent}\r\nConnection: close\r\n\r\n").unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(headers.contains("vary: User-Agent"));
        assert!(headers.contains("cache-control: no-store"));
        let instance: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(instance["api_versions"], expected);
        assert_eq!(instance["configuration"], configuration);
    }
    configuration
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn composer_limits() {
    use serde_json::json;
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut admin, [alice, _, _]) = local_accounts().await;
    grant(&mut admin, alice, 1, "write").await;
    let limits = check_discovery(false);
    let submit = |body: serde_json::Value, code: u16| {
        let response = post_with_headers(
            "/api/v1/statuses",
            "application/json",
            &body.to_string(),
            &format!("Authorization: Bearer {:064x}\r\n", 1),
        );
        assert!(
            response.starts_with(&format!("HTTP/1.1 {code} ")),
            "{response}"
        );
        response
    };
    let max = limits["statuses"]["max_characters"].as_u64().unwrap() as usize;
    let text = "🦊".repeat(max);
    let response = submit(json!({"visibility":"public","status":text}), 200);
    let status: serde_json::Value =
        serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
    let id = status["id"].as_str().unwrap();
    submit(
        json!({"visibility":"public","status":format!("{text}é")}),
        422,
    );
    let edited = "🐾".repeat(max);
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("status", &edited)
        .finish();
    status_http::mutate("PUT", id, 1, &form, &[200]);
    let result = status_http::read(id, 0, 200);
    assert_eq!(result["content"], format!("<p>{edited}</p>"));
    status_http::mutate("PUT", id, 1, &format!("status={text}x"), &[422]);
    let link = limits["statuses"]["characters_reserved_per_url"]
        .as_u64()
        .unwrap() as usize;
    let url = |n| format!("{} https://one.test/{}", "a".repeat(n), "b".repeat(80));
    submit(json!({"visibility":"public","status":url(max-link-1)}), 200);
    submit(json!({"visibility":"public","status":url(max-link)}), 422);
    let warning = "é".repeat(
        limits["statuses"]["max_spoiler_characters"]
            .as_u64()
            .unwrap() as usize,
    );
    submit(
        json!({"visibility":"public","status":"x","spoiler_text":warning}),
        200,
    );
    submit(
        json!({"visibility":"public","status":"x","spoiler_text":format!("{warning}é")}),
        422,
    );
    submit(
        json!({"visibility":"public","status":format!("https://one.test/{}", "b".repeat(20_000))}),
        422,
    );
    submit(
        json!({"visibility":"public","status":"x".repeat(96*1024)}),
        413,
    );
    let polls = &limits["polls"];
    let min = polls["min_expiration"].as_u64().unwrap();
    let max = polls["max_expiration"].as_u64().unwrap();
    let chars = polls["max_characters_per_option"].as_u64().unwrap() as usize;
    let mut options = vec!["é".repeat(chars), "b".into(), "c".into(), "d".into()];
    let poll = |options: &[String], expiry, code| {
        submit(
            json!({"visibility":"public","status":"pick","poll":{"options":options,"expires_in":expiry}}),
            code,
        );
    };
    poll(&options, min, 200);
    poll(&options, max, 200);
    poll(&options, min - 1, 422);
    poll(&options, max + 1, 422);
    options.push("e".into());
    poll(&options, max, 422);
    options.pop();
    options[0].push('é');
    poll(&options, max, 422);

    sqlx::query(
        "INSERT INTO fedis.media(account_id,uploader,kind,state)
        SELECT account_id,id,'image','ready' FROM fedis.account_memberships
        CROSS JOIN generate_series(1,5) WHERE account_id=$1",
    )
    .bind(alice)
    .execute(&mut admin)
    .await
    .unwrap();
    let media = |ids: &[&str], code| {
        submit(
            json!({"visibility":"public","status":"images","media_ids":ids}),
            code,
        );
    };
    media(&["1"], 422);
    status_http::mutate(
        "PUT",
        id,
        1,
        r#"{"status":"images","media_ids":["1"]}"#,
        &[422],
    );
    drop(server);
    let (_root, _server) = serve_with_store(&cluster);
    check_discovery(true);
    media(&["1", "2", "3", "4", "5"], 422);
    media(&["1", "2", "3", "4"], 200);
}

fn serve_with_store(cluster: &Cluster) -> (tempfile::TempDir, Server) {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let server = wait_for_server(configured(
        &cluster.address(5432),
        "one.test",
        "serve",
        &[("FEDIS_MEDIA_ROOT", root.path().to_str().unwrap())],
    ));
    (root, server)
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn custom_emojis() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, _, _]) = local_accounts().await;
    grant(&mut admin, alice, 1, "read").await;
    for key in [0, 1] {
        let (headers, catalog) = feed("/api/v1/custom_emojis", key, 200);
        assert!(headers.contains("content-type: application/json"));
        assert_eq!(catalog, serde_json::json!([]));
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn announcements_and_filters() -> Result<(), sqlx::Error> {
    use sha2::{Digest, Sha256};
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, _, _]) = local_accounts().await;
    sqlx::query("SELECT fedis.enroll_client(client_id) FROM fedis.oauth_applications WHERE id>0")
        .execute(&mut admin)
        .await?;
    grant(&mut admin, alice, 1, "read").await;
    grant(&mut admin, alice, 2, "read:filters").await;
    grant(&mut admin, alice, 3, "read:notifications").await;
    sqlx::query(
        "INSERT INTO fedis.app_tokens(token_digest,application_id,grant_generation,scopes)
        SELECT $1,id,grant_generation,ARRAY['read'] FROM fedis.oauth_applications WHERE id>0",
    )
    .bind(Sha256::digest(format!("{:064x}", 4)).as_slice())
    .execute(&mut admin)
    .await?;
    let announcements = "/api/v1/announcements";
    let filters = "/api/v2/filters";
    for path in [announcements, filters] {
        assert_eq!(feed(path, 1, 200).1, serde_json::json!([]));
        assert_eq!(feed(path, 2, 200).1, serde_json::json!([]));
        feed(path, 0, 401);
        feed(path, 4, 422);
        let response = post_with_headers(
            path,
            "application/json",
            "{}",
            &format!("Authorization: Bearer {:064x}\r\n", 1),
        );
        assert!(response.starts_with("HTTP/1.1 405 "));
    }
    assert_eq!(feed(announcements, 3, 200).1, serde_json::json!([]));
    feed(filters, 3, 403);
    sqlx::query("DELETE FROM fedis.user_tokens WHERE code_digest=$1")
        .bind(vec![1u8; 32])
        .execute(&mut admin)
        .await?;
    for path in [announcements, filters] {
        feed(path, 1, 401);
    }
    sqlx::query("REVOKE EXECUTE ON FUNCTION fedis.verify_token(bytea) FROM fedis_runtime")
        .execute(&mut admin)
        .await?;
    for path in [announcements, filters] {
        assert_eq!(feed(path, 2, 503).1["error"], "server_error");
    }
    Ok(())
}

async fn grant_editor(
    admin: &mut sqlx::PgConnection,
    alice: i64,
    bob: i64,
) -> Result<(), sqlx::Error> {
    use sha2::{Digest, Sha256};
    // Bob also edits Alice's locked profile.
    sqlx::query("WITH editor AS (
        INSERT INTO fedis.account_memberships(user_id,account_id,role)
        SELECT user_id,$1,'editor' FROM fedis.account_memberships WHERE account_id=$2 RETURNING id)
        INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
        SELECT $3,$4,editor.id,a.id,a.grant_generation,'https://a.test/end',ARRAY['read','write']
        FROM editor JOIN fedis.oauth_applications a ON a.id>0")
        .bind(alice).bind(bob).bind(Sha256::digest(format!("{:064x}",4)).as_slice())
        .bind(vec![4u8;32]).execute(admin).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn posting_defaults() -> Result<(), sqlx::Error> {
    use serde_json::json;
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, _]) = local_accounts().await;
    grant(&mut admin, alice, 1, "read").await;
    grant(&mut admin, bob, 2, "read:accounts").await;
    grant(&mut admin, alice, 3, "write").await;
    grant_editor(&mut admin, alice, bob).await?;
    let account = "/api/v1/accounts/verify_credentials";
    let preferences = "/api/v1/preferences";
    for (key, id, visibility) in [
        (1, alice, "private"),
        (2, bob, "public"),
        (4, alice, "private"),
    ] {
        let identity = feed(account, key, 200).1;
        assert_eq!(identity["id"], id.to_string());
        let source = &identity["source"];
        assert_eq!(source["privacy"], visibility);
        assert_eq!(source["sensitive"], false);
        assert_eq!(source.get("language"), Some(&serde_json::Value::Null));
        assert_eq!(
            feed(preferences, key, 200).1,
            json!({
                "posting:default:visibility":source["privacy"],
                "posting:default:quote_policy":null,
                "posting:default:language":source["language"],
                "posting:default:sensitive":false,
                "reading:home:order":"activity",
                "reading:expand:media":"default",
                "reading:expand:spoilers":false
            })
        );
        assert_search_account(&feed(&format!("/api/v1/accounts/{id}"), key, 200).1);
    }
    for path in [account, preferences] {
        feed(path, 0, 401);
        feed(path, 3, 403);
    }
    for (key, body, code) in [
        (3, "status=x", 422),
        (4, "status=x&visibility=private", 403),
    ] {
        let response = post_with_headers(
            "/api/v1/statuses",
            "application/x-www-form-urlencoded",
            body,
            &format!("Authorization: Bearer {key:064x}\r\n"),
        );
        assert!(
            response.starts_with(&format!("HTTP/1.1 {code} ")),
            "{response}"
        );
    }
    status_http::send(
        "/api/v1/statuses",
        3,
        "status=x&visibility=private",
        "owner",
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT audience::text FROM fedis.posts")
            .fetch_all(&mut admin)
            .await?,
        ["followers"]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn publish_status() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, _]) = local_accounts().await;
    defer_home(&mut admin).await;
    grant(&mut admin, alice, 1, "write:statuses").await;
    grant(&mut admin, bob, 2, "write").await;
    grant(&mut admin, alice, 3, "read").await;
    let send = |token: u8, key: &str, body: &str, status: u16| {
        let response = post_with_headers(
            "/api/v1/statuses",
            if body.starts_with('{') {
                "application/json"
            } else {
                "application/x-www-form-urlencoded"
            },
            body,
            &format!("Authorization: Bearer {token:064x}\r\nIdempotency-Key: {key}\r\n"),
        );
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status} ")),
            "{response}"
        );
        serde_json::from_str::<serde_json::Value>(response.split_once("\r\n\r\n").unwrap().1)
            .unwrap()
    };
    let body = "status=first+version&visibility=private";
    send(0, "repeat", body, 401);
    send(3, "repeat", body, 403);
    send(1, "repeat", "status=x&visibility=limited", 422);
    send(1, "repeat", "status=x&visibility=public&media_ids[]=1", 422);
    let publish = || send(1, "repeat", body, 200);
    let first = std::thread::scope(|s| {
        let others = (0..3).map(|_| s.spawn(publish)).collect::<Vec<_>>();
        let first = publish();
        for other in others {
            assert_eq!(other.join().unwrap(), first);
        }
        first
    });
    first["id"].as_str().unwrap().parse::<i64>().unwrap();
    let counts = || {
        sqlx::query_as::<_, (i64, i64, i64, i64)>(
            "SELECT (SELECT count(*) FROM fedis.posts),(SELECT count(*) FROM fedis.post_events),(SELECT count(*) FROM fedis.jobs),(SELECT count(*) FROM fedis.post_recipients)",
        )
    };
    assert_eq!(counts().fetch_one(&mut admin).await.unwrap(), (1, 1, 2, 0));
    assert_ne!(send(2, "repeat", body, 200)["id"], first["id"]);
    sqlx::query("UPDATE fedis.publish_keys SET expires_at=now()")
        .execute(&mut admin)
        .await
        .unwrap();
    assert_ne!(publish()["id"], first["id"]);
    let direct = format!(r#"{{"status":"<x>","visibility":"direct","recipient_ids":["{bob}"]}}"#);
    sqlx::query(
        "ALTER TABLE fedis.jobs ADD CONSTRAINT fail CHECK (kind <> 'notifications') NOT VALID",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    send(1, "rollback", &direct, 503);
    assert_eq!(counts().fetch_one(&mut admin).await.unwrap(), (3, 3, 6, 0));
    sqlx::query("ALTER TABLE fedis.jobs DROP CONSTRAINT fail")
        .execute(&mut admin)
        .await
        .unwrap();
    send(1, "rollback", &direct, 200);
    assert_eq!(counts().fetch_one(&mut admin).await.unwrap(), (4, 4, 8, 1));
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT content_html FROM fedis.posts WHERE audience='direct'"
        )
        .fetch_one(&mut admin)
        .await
        .unwrap(),
        "<p>&lt;x&gt;</p>"
    );
    // A replacement token with narrower permissions cannot replay a
    // restricted result by substituting a public payload.
    sqlx::query("INSERT INTO fedis.membership_permissions SELECT id,'read_direct',false FROM fedis.account_memberships WHERE account_id=$1")
        .bind(alice).execute(&mut admin).await.unwrap();
    grant(&mut admin, alice, 4, "write").await;
    send(4, "rollback", "status=x&visibility=public", 403);
    send(4, "public", "status=x&visibility=public", 200);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn follow_requests() {
    use serde_json::json;
    use status_http::send;
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol]) = local_accounts().await;
    defer_home(&mut db).await;
    for (account, key, scope) in [
        (alice, 1, "read:follows"),
        (alice, 2, "write:follows"),
        (bob, 3, "follow"),
        (carol, 4, "follow"),
        (alice, 5, "follow"),
    ] {
        grant(&mut db, account, key, scope).await;
    }
    let path = "/api/v1/follow_requests";
    let follow = format!("/api/v1/accounts/{alice}/follow");
    let withdraw = format!("/api/v1/accounts/{alice}/unfollow");
    send(&follow, 4, "", "first");
    send(&follow, 3, "", "second");
    feed(path, 0, 401);
    feed(path, 2, 403);
    feed(&format!("{path}?limit=41"), 1, 400);
    assert_eq!(feed(path, 3, 200).1, json!([]));
    let (headers, page) = feed(&format!("{path}?limit=1"), 1, 200);
    assert_eq!(page.as_array().unwrap().len(), 1);
    assert_eq!(page[0]["id"], bob.to_string());
    let older = headers
        .split_once("<https://one.test")
        .unwrap()
        .1
        .split_once(">; rel=\"next\"")
        .unwrap()
        .0;
    assert!(older.starts_with(&format!("{path}?limit=1&max_id=")));
    send(&withdraw, 3, "", "withdraw");
    let remaining = feed(older, 5, 200).1;
    assert_eq!(remaining[0]["id"], carol.to_string());
    assert_eq!(feed(path, 1, 200).1, remaining);
    send(&follow, 3, "", "replace");
    assert_eq!(feed(&older.replace("max_id", "since_id"), 1, 200).1, page);

    sqlx::query("INSERT INTO fedis.membership_permissions SELECT id,'manage_follows',false FROM fedis.account_memberships WHERE account_id=$1")
        .bind(alice).execute(&mut db).await.unwrap();
    feed(path, 1, 401);
    grant(&mut db, alice, 6, "read").await;
    feed(path, 6, 403);
    support::check_counts(&mut db).await;
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn local_follows() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, carol]) = local_accounts().await;
    grant(&mut admin, alice, 1, "write").await;
    grant(&mut admin, bob, 2, "write:follows").await;
    grant(&mut admin, carol, 3, "follow").await;
    grant(&mut admin, alice, 4, "read").await;
    let follow = format!("/api/v1/accounts/{alice}/follow");
    let approve = format!("/api/v1/follow_requests/{bob}/authorize");
    let send = |path: &str, key: u8, status: u16| {
        let response = post_with_headers(
            path,
            "application/json",
            "{}",
            &format!("Authorization: Bearer {key:064x}\r\n"),
        );
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status} ")),
            "{response}"
        );
        serde_json::from_str::<serde_json::Value>(response.split_once("\r\n\r\n").unwrap().1)
            .unwrap()
    };
    send(&follow, 0, 401);
    send(&follow, 1, 403);
    std::thread::scope(|s| {
        let other = s.spawn(|| send(&follow, 2, 200));
        let pending = send(&follow, 2, 200);
        assert_eq!(other.join().unwrap(), pending);
        assert_eq!(pending["id"], alice.to_string());
        assert_eq!(pending["requested"], true);
        assert_eq!(pending["following"], false);
    });
    let requests = "/api/v1/follow_requests";
    let pending = || feed(requests, 4, 200).1;
    assert_eq!(pending()[0]["id"], bob.to_string());
    send(&approve, 3, 404);
    send(&approve, 4, 403);
    let states = || sqlx::query_scalar::<_, bool>("SELECT active FROM fedis.local_follows");
    assert_eq!(states().fetch_all(&mut admin).await.unwrap(), [false]);
    let accepted = send(&approve, 1, 200);
    assert_eq!(pending(), serde_json::json!([]));
    assert_eq!(accepted["id"], bob.to_string());
    assert_eq!(accepted["followed_by"], true);
    assert_eq!(accepted["requested_by"], false);
    send(&approve, 1, 404);
    let active = send(&follow, 2, 200);
    assert_eq!(active["following"], true);
    assert_eq!(active["requested"], false);
    assert_eq!(states().fetch_all(&mut admin).await.unwrap(), [true]);
    let unlocked = format!("/api/v1/accounts/{bob}/follow");
    let reciprocal = send(&unlocked, 1, 200);
    assert_eq!(reciprocal["following"], true);
    assert_eq!(reciprocal["followed_by"], true);
    let reject = format!("/api/v1/follow_requests/{bob}/reject");
    let withdraw = format!("/api/v1/accounts/{alice}/unfollow");
    let block = format!("/api/v1/accounts/{bob}/block");
    send(&reject, 1, 404);
    assert_eq!(send(&withdraw, 2, 200)["following"], false);
    assert_eq!(send(&withdraw, 2, 200)["followed_by"], true);
    let request = send(&follow, 2, 200);
    assert_eq!(request["request_id"], "2");
    send(&approve, 1, 404);
    send(&reject, 1, 404);
    assert_eq!(pending()[0]["id"], bob.to_string());
    send(&format!("{reject}?request_id=2"), 1, 200);
    assert_eq!(pending(), serde_json::json!([]));
    send(&format!("{approve}?request_id=2"), 1, 404);
    assert_eq!(send(&follow, 2, 200)["request_id"], "3");
    send(&format!("{approve}?request_id=2"), 1, 404);
    send(&format!("{reject}?request_id=2"), 1, 404);
    send(&format!("{approve}?request_id=3&request_id=2"), 1, 400);

    let mut socket = TcpStream::connect(HTTP).unwrap();
    socket.set_read_timeout(Some(LIMIT)).unwrap();
    write!(socket,"GET /api/v1/follow_requests/{bob} HTTP/1.1\r\nHost: one.test\r\nAuthorization: Bearer {:064x}\r\nConnection: close\r\n\r\n",1).unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200 "));
    assert!(response.contains(r#""requested_by_id":"3""#));

    let race = |generation, path: &str, key| {
        std::thread::scope(|s| {
            let competing = s.spawn(|| send(path, key, 200));
            let result = post_with_headers(
                &format!("{approve}?request_id={generation}"),
                "application/json",
                "{}",
                &format!("Authorization: Bearer {:064x}\r\n", 1),
            );
            assert!(
                result.starts_with("HTTP/1.1 200 ") || result.starts_with("HTTP/1.1 404 "),
                "{result}"
            );
            competing.join().unwrap()
        })
    };
    assert_eq!(race(3, &withdraw, 2)["requested"], false);
    assert_eq!(states().fetch_all(&mut admin).await.unwrap(), [true]);
    assert_eq!(send(&follow, 2, 200)["request_id"], "4");
    send(&format!("{approve}?request_id=3"), 1, 404);
    send(&format!("{approve}?request_id=4"), 1, 200);
    send(&withdraw, 2, 200);
    assert_eq!(send(&follow, 2, 200)["request_id"], "5");
    grant(&mut admin, alice, 6, "write:blocks").await;
    send(&unlocked, 6, 403);
    send(&format!("/api/v1/accounts/{alice}/block"), 2, 403);
    assert_eq!(pending()[0]["id"], bob.to_string());
    assert_eq!(race(5, &block, 6)["blocking"], true);
    assert_eq!(pending(), serde_json::json!([]));
    assert!(states().fetch_all(&mut admin).await.unwrap().is_empty());
    assert_eq!(send(&block, 6, 200)["following"], false);
    assert_eq!(send(&withdraw, 2, 200)["blocked_by"], true);
    send(&format!("{approve}?request_id=5"), 1, 404);
    send(&follow, 2, 404);
    send(&unlocked, 1, 404);

    sqlx::query("INSERT INTO fedis.membership_permissions SELECT id,'manage_follows',false FROM fedis.account_memberships WHERE account_id=$1").bind(alice).execute(&mut admin).await.unwrap();
    send(&approve, 1, 401);
    grant(&mut admin, alice, 5, "write").await;
    send(&approve, 5, 403);
    send(&unlocked, 5, 403);
    send(&block, 5, 200);
    sqlx::query("INSERT INTO fedis.membership_permissions SELECT id,'manage_blocks',false FROM fedis.account_memberships WHERE account_id=$1").bind(alice).execute(&mut admin).await.unwrap();
    grant(&mut admin, alice, 7, "write:blocks").await;
    send(&block, 7, 403);
    support::check_counts(&mut admin).await;
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn tracking_params() {
    use status_http::{mutate, read, send};
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut admin, [alice, _, _]) = local_accounts().await;
    grant(&mut admin, alice, 1, "write").await;
    let post = |key| {
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("status", "https://youtu.be/v?si=x&t=42")
            .append_pair("visibility", "public")
            .finish();
        send("/api/v1/statuses", 1, &form, key)["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let id = post("default");
    assert_eq!(
        read(&id, 0, 200)["content"],
        format!("<p>{}</p>", link("https://youtu.be/v?t=42"))
    );
    let edit = r#"{"status":"https://news.test/a?id=1&at_medium=social#text"}"#;
    mutate("PUT", &id, 1, edit, &[200]);
    let updated = read(&id, 0, 200);
    let clean = format!("<p>{}</p>", link("https://news.test/a?id=1#text"));
    assert_eq!(updated["content"], clean);
    let sources: (String,String) = sqlx::query_as(
        "SELECT r.source_text,p.source_text FROM fedis.posts p JOIN fedis.post_revisions r ON p.id=r.post_id WHERE p.id=$1")
        .bind(id.parse::<i64>().unwrap()).fetch_one(&mut admin).await.unwrap();
    assert_eq!(sources.0, "https://youtu.be/v?t=42");
    assert_eq!(sources.1, "https://news.test/a?id=1#text");

    drop(server);
    let server = wait_for_server(configured(
        &cluster.address(5432),
        "one.test",
        "serve",
        &[("FEDIS_STRIP_TRACKING_PARAMS", "false")],
    ));
    let id = post("disabled");
    assert_eq!(
        read(&id, 0, 200)["content"],
        format!("<p>{}</p>", link("https://youtu.be/v?si=x&t=42"))
    );
    mutate("PUT", &id, 1, edit, &[200]);
    assert_eq!(
        read(&id, 0, 200)["content"],
        format!(
            "<p>{}</p>",
            link("https://news.test/a?id=1&at_medium=social#text")
        )
    );
    drop(server);
    let _server = serving(&cluster.address(5432), "one.test");
    let history = read(&format!("{id}/history"), 0, 200);
    // Reading cleans the target of a link and what it shows alike.
    assert_eq!(
        history[0]["content"],
        format!("<p>{}</p>", link("https://youtu.be/v?t=42"))
    );
    assert_eq!(history[1]["content"], clean);
    // The source does not reveal more than the post.
    sqlx::query("UPDATE fedis.user_tokens SET scopes=ARRAY['read','write']")
        .execute(&mut admin)
        .await
        .unwrap();
    let plain = "https://news.test/a?id=1#text";
    assert_eq!(read(&format!("{id}/source"), 1, 200)["text"], plain);
    assert_eq!(mutate("DELETE", &id, 1, "", &[200])["text"], plain);
}

/// How Fedis writes a web address
fn link(url: &str) -> String {
    let start = url.find("//").unwrap() + 2;
    let (scheme, rest) = url.split_at(start);
    let cut = if rest.len() > 31 { 30 } else { rest.len() };
    let class = if rest.len() > 31 { "ellipsis" } else { "" };
    let [url, shown, hidden] =
        [url, &rest[..cut], &rest[cut..]].map(|part| part.replace('&', "&amp;"));
    format!(
        r#"<a href="{url}" target="_blank" rel="nofollow noopener" translate="no"><span class="invisible">{scheme}</span><span class="{class}">{shown}</span><span class="invisible">{hidden}</span></a>"#
    )
}

/// Every reader gets the same links. Everything that comes from the text, such
/// as hashtags, search and limits, stays as it was.
#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn post_links() -> Result<(), sqlx::Error> {
    use serde_json::{Value, json};
    use status_http::{mutate, read};
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol]) = local_accounts().await;
    for (account, key) in [(alice, 1), (bob, 2), (carol, 3)] {
        grant(&mut db, account, key, "write").await;
    }
    sqlx::query("UPDATE fedis.user_tokens SET scopes=ARRAY['read','write']")
        .execute(&mut db)
        .await?;
    let post = |text: &str, visibility: &str, extra: Value| -> (u16, Value) {
        let mut body = json!({"status":text,"visibility":visibility});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let response = post_with_headers(
            "/api/v1/statuses",
            "application/json",
            &body.to_string(),
            &format!("Authorization: Bearer {:064x}\r\n", 1),
        );
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        let code = head[9..12].parse().unwrap();
        (code, serde_json::from_str(body).unwrap_or_default())
    };
    let person = |name: &str| {
        format!(
            r#"<span class="h-card" translate="no"><a href="https://one.test/@{name}" class="u-url mention">@<span>{name}</span></a></span>"#
        )
    };
    let tag = |shown: &str, name: &str| {
        format!(
            r#"<a href="https://one.test/tags/{name}" class="mention hashtag" rel="tag">#<span>{shown}</span></a>"#
        )
    };
    let id = |post: &Value| post["id"].as_str().unwrap().to_owned();

    let text =
        "@Bob (https://a.test/?x=1&y=2), #Straße <img src=x onerror=\"y\"> javascript:z @nobody";
    let first = format!(
        "<p>{} ({}), {} &lt;img src=x onerror=&quot;y&quot;&gt; javascript:z @nobody</p>",
        person("bob"),
        link("https://a.test/?x=1&y=2"),
        tag("Straße", "strasse"),
    );
    let (code, status) = post(
        text,
        "public",
        json!({"spoiler_text":"https://c.test/ #cw"}),
    );
    assert_eq!((code, &status["content"]), (200, &json!(first)));
    assert_eq!(status["spoiler_text"], "https://c.test/ #cw");
    assert_eq!(status["tags"][0]["name"], "strasse");
    assert_eq!(status["tags"].as_array().unwrap().len(), 1);
    let post_id = id(&status);
    let note = async |db: &mut sqlx::PgConnection, id: &str| -> Result<[Value; 2], sqlx::Error> {
        let (read, sent): (String, String) = sqlx::query_as(
            "SELECT fedis.read_note(p.object_uri,NULL),c.payload::text FROM fedis.posts p
             JOIN fedis.post_events e ON (e.post_id,e.version)=(p.id,p.version)
             JOIN fedis.outbound_creates c ON c.event=e.id WHERE p.id=$1",
        )
        .bind(id.parse::<i64>().unwrap())
        .fetch_one(db)
        .await?;
        let [read, sent]: [Value; 2] = [read, sent].map(|doc| serde_json::from_str(&doc).unwrap());
        assert_eq!(read, sent["object"]);
        Ok([read["content"].clone(), sent["type"].clone()])
    };
    assert_eq!(
        note(&mut db, &post_id).await?,
        [json!(first), json!("Create")]
    );

    let second = format!(
        "<p>{} and {}<br>{}</p>",
        tag("New", "new"),
        person("carol"),
        link("http://b.test/a_(b)")
    );
    let edited = mutate(
        "PUT",
        &post_id,
        1,
        &json!({"status":"#New and @carol@one.test\nhttp://b.test/a_(b)"}).to_string(),
        &[200],
    );
    assert_eq!(edited["content"], second);
    assert_eq!(read(&post_id, 0, 200)["content"], second);
    assert_eq!(
        note(&mut db, &post_id).await?,
        [json!(second), json!("Update")]
    );
    let history = read(&format!("{post_id}/history"), 0, 200);
    assert_eq!(history.as_array().unwrap().len(), 2);
    assert_eq!(
        (&history[0]["content"], &history[1]["content"]),
        (&json!(first), &json!(second))
    );

    // Hashtags and search know the text only, not the markup around it.
    let found = |tag: &str| feed(&format!("/api/v1/timelines/tag/{tag}"), 0, 200).1;
    assert_eq!(found("new")[0]["id"], post_id);
    assert_eq!(found("stra%C3%9Fe"), json!([]));
    let (tags, searched): (Vec<String>, bool) = sqlx::query_as(
        "SELECT ARRAY(SELECT tag FROM fedis.post_tags WHERE post_id=p.id),
            s.terms=to_tsvector('simple',p.spoiler_text||' '||p.source_text)
         FROM fedis.posts p JOIN fedis.post_search s ON s.post_id=p.id WHERE p.id=$1",
    )
    .bind(post_id.parse::<i64>().unwrap())
    .fetch_one(&mut db)
    .await?;
    assert_eq!((tags, searched), (vec!["new".to_owned()], true));

    // Only people who are mentioned get a link.
    let (_, private) = post("@bob https://a.test/", "private", json!({}));
    assert_eq!(private["mentions"], json!([]));
    assert_eq!(
        private["content"],
        format!("<p>@bob {}</p>", link("https://a.test/"))
    );
    let (_, direct) = post("@bob hi", "direct", json!({}));
    assert_eq!(direct["content"], format!("<p>{} hi</p>", person("bob")));
    let (_, silent) = post(
        "@bob @carol hi",
        "direct",
        json!({"recipient_ids":[carol.to_string()]}),
    );
    assert_eq!(
        silent["content"],
        format!("<p>@bob {} hi</p>", person("carol"))
    );

    // Two people with the same name can be told apart.
    let other = "https://peer.test/users/bob";
    sqlx::query(
        "SELECT fedis.cache_actor($1,'bob','peer.test',$1||'#key','pem',$1||'/inbox',$1||'/inbox')",
    )
    .bind(other)
    .execute(&mut db)
    .await?;
    let (_, both) = post("@bob@peer.test @bob @carol", "public", json!({}));
    let remote = person("bob")
        .replace("https://one.test/@bob", other)
        .replace("<span>bob<", "<span>bob@peer.test<");
    assert_eq!(
        both["content"],
        format!("<p>{remote} {} {}</p>", person("bob"), person("carol"))
    );

    // Links leave the limit of a post alone. It counts the text.
    for (text, code) in [
        ("#a ".repeat(1666) + "ab", 200),
        ("#a ".repeat(1666) + "abc", 422),
        ("https://a.test/ ".repeat(312) + &"x".repeat(8), 200),
        (
            format!("https://a.test/{} {}", "é".repeat(4000), "x".repeat(4976)),
            200,
        ),
    ] {
        let (status, body) = post(&text, "public", json!({}));
        assert_eq!(status, code, "{}", &text[..20]);
        if code == 200 {
            let sent = note(&mut db, &id(&body)).await?;
            assert!(sent[0].as_str().unwrap().len() < 256 * 1024);
            assert!(sent[0].as_str().unwrap().contains("<a href="));
        }
    }
    Ok(())
}

mod status_http {
    use super::*;
    pub(super) fn send(path: &str, key: u8, body: &str, retry: &str) -> serde_json::Value {
        let response = post_with_headers(
            path,
            "application/x-www-form-urlencoded",
            body,
            &format!("Authorization: Bearer {key:064x}\r\nIdempotency-Key: {retry}\r\n"),
        );
        assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
        serde_json::from_str::<serde_json::Value>(response.split_once("\r\n\r\n").unwrap().1)
            .unwrap()
    }
    pub(super) fn read(id: &str, key: u8, status: u16) -> serde_json::Value {
        let mut socket = TcpStream::connect(HTTP).unwrap();
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        let auth = if key == 0 {
            String::new()
        } else {
            format!("Authorization: Bearer {key:064x}\r\n")
        };
        write!(socket,"GET /api/v1/statuses/{id} HTTP/1.1\r\nHost: one.test\r\n{auth}Connection: close\r\n\r\n").unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status} ")),
            "{response}"
        );
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(headers.contains("cache-control: no-store"));
        if status == 404 {
            assert_eq!(body, r#"{"error":"Not Found"}"#)
        }
        serde_json::from_str::<serde_json::Value>(body).unwrap()
    }
    pub(super) fn mutate(
        method: &str,
        id: &str,
        key: u8,
        body: &str,
        expected: &[u16],
    ) -> serde_json::Value {
        let mut socket = TcpStream::connect(HTTP).unwrap();
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        let media = if body.starts_with('{') {
            "application/json"
        } else {
            "application/x-www-form-urlencoded"
        };
        write!(socket,"{method} /api/v1/statuses/{id} HTTP/1.1\r\nHost: one.test\r\nAuthorization: Bearer {key:064x}\r\nContent-Type: {media}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        assert!(
            expected
                .iter()
                .any(|code| response.starts_with(&format!("HTTP/1.1 {code} "))),
            "{response}"
        );
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(headers.contains("cache-control: no-store"));
        serde_json::from_str::<serde_json::Value>(body).unwrap()
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn android_status_response() {
    use serde_json::json;
    use status_http::read;

    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, _]) = local_accounts().await;
    grant(&mut admin, alice, 1, "write").await;
    grant(&mut admin, alice, 2, "write:statuses").await;
    sqlx::query(
        "UPDATE fedis.user_tokens SET scopes=ARRAY['read','write'] WHERE scopes=ARRAY['write']",
    )
    .execute(&mut admin)
    .await
    .unwrap();

    let publish = |key: &str, body: serde_json::Value| {
        let response = post_with_headers(
            "/api/v1/statuses",
            "application/json",
            &body.to_string(),
            &format!(
                "Authorization: Bearer {:064x}\r\nIdempotency-Key: {key}\r\n",
                1
            ),
        );
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(headers.starts_with("HTTP/1.1 200 "), "{response}");
        assert!(headers.contains("cache-control: no-store"));
        serde_json::from_str::<serde_json::Value>(body).unwrap()
    };
    let post = publish(
        "first",
        json!({"status":"Hello & welcome\nhttps://one.test/","visibility":"public"}),
    );
    let id = post["id"].as_str().unwrap();
    let account = &post["account"];
    assert_eq!(account["id"], alice.to_string());
    assert_eq!(account["username"], "alice");
    assert_eq!(account["acct"], "alice");
    assert_eq!(account["url"], "https://one.test/@alice");
    for key in ["created_at", "display_name", "note", "avatar", "header"] {
        assert!(account[key].is_string(), "{key}");
    }
    assert!(account.get("source").is_none());
    assert_eq!(
        post["uri"],
        format!("https://one.test/users/alice/statuses/{id}")
    );
    assert!(post["created_at"].is_string());
    assert_eq!(post["visibility"], "public");
    assert_eq!(
        post["content"],
        format!(
            "<p>Hello &amp; welcome<br>{}</p>",
            link("https://one.test/")
        )
    );
    assert_eq!(post["spoiler_text"], "");
    for key in ["media_attachments", "mentions", "tags", "emojis"] {
        assert_eq!(post[key], json!([]), "{key}");
    }
    assert_eq!(read(id, 1, 200), post);
    assert_eq!(
        publish("first", json!({"status":"changed","visibility":"private"})),
        post
    );

    let dm = publish(
        "dm",
        json!({"status":"#Hello","visibility":"direct","recipient_ids":[bob.to_string()]}),
    );
    assert_eq!(dm["visibility"], "direct");
    assert_eq!(dm["mentions"][0]["acct"], "bob");
    assert_eq!(
        dm["tags"],
        json!([{"name":"hello","url":"https://one.test/tags/hello"}])
    );
    assert!(dm.get("recipient_ids").is_none());
    // A write-only token cannot use a retry to read a previous post.
    assert_eq!(
        status_http::send("/api/v1/statuses", 2, "status=x&visibility=public", "dm"),
        json!({"id":dm["id"]})
    );
    read(dm["id"].as_str().unwrap(), 2, 403);

    sqlx::query("UPDATE fedis.user_tokens SET scopes=ARRAY['read:statuses','write:statuses'] WHERE scopes=ARRAY['write:statuses']")
        .execute(&mut admin).await.unwrap();
    let tags = (0..50)
        .map(|n| format!("%23tag{n:02}"))
        .collect::<Vec<_>>()
        .join("+");
    let tagged = status_http::send(
        "/api/v1/statuses",
        2,
        &format!("status={tags}&visibility=private"),
        "tags",
    );
    assert_eq!(tagged["account"]["id"], alice.to_string());
    assert_eq!(tagged["tags"].as_array().unwrap().len(), 40);
    assert_eq!(tagged["tags"][39]["name"], "tag39");
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn local_post_compatibility() {
    use status_http::{mutate, read, send};
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut admin, [alice, bob, carol]) = local_accounts().await;
    grant(&mut admin, alice, 1, "write").await;
    grant(&mut admin, bob, 2, "write").await;
    grant(&mut admin, alice, 3, "read").await;
    grant(&mut admin, bob, 4, "read:statuses").await;
    grant(&mut admin, carol, 5, "read").await;

    // Mirror the isolated reference run in docs/experiments/mastodon.sh.
    let run = |key: &str, suffix: &str| {
        let pending = send(&format!("/api/v1/accounts/{alice}/follow"), 2, "", "follow");
        assert_eq!(pending["requested"], true);
        assert_eq!(pending["following"], false);
        let publish = || {
            send(
                "/api/v1/statuses",
                1,
                "status=first+version&visibility=private",
                key,
            )
        };
        let post = publish();
        let id = post["id"].as_str().unwrap();
        assert_eq!(id.parse::<u64>().unwrap().to_string(), id);
        assert_eq!(post, serde_json::json!({"id":id}));
        assert_eq!(publish(), post);
        for viewer in [4, 5, 0] {
            read(id, viewer, 404);
        }

        let approved = send(
            &format!("/api/v1/follow_requests/{bob}/authorize{suffix}"),
            1,
            "",
            "approve",
        );
        assert_eq!(approved["followed_by"], true);
        assert_eq!(approved["requested_by"], false);
        let before = read(id, 4, 200);
        assert_eq!(before["id"], id);
        assert_eq!(before["visibility"], "private");
        assert_eq!(before["content"], "<p>first version</p>");
        assert!(before.get("edited_at").unwrap().is_null());
        read(id, 5, 404);

        let edit = mutate("PUT", id, 1, "status=second+version", &[200]);
        assert_eq!(edit, post);
        let after = read(id, 4, 200);
        for field in ["id", "uri", "url", "created_at", "visibility"] {
            assert_eq!(after.get(field).unwrap(), &before[field]);
        }
        assert!(after["edited_at"].is_string());
        assert_eq!(after["content"], "<p>second version</p>");
        let history = format!("{id}/history");
        let versions = read(&history, 4, 200);
        assert_eq!(versions.as_array().unwrap().len(), 2);
        assert_eq!(versions[0]["content"], before["content"]);
        assert_eq!(versions[1]["content"], after["content"]);
        for (label, value) in [("Lookup", &before), ("History item", &versions[0])] {
            println!(
                "{label} fields {:?}",
                value.as_object().unwrap().keys().collect::<Vec<_>>()
            );
        }
        read(&history, 5, 404);

        let withdrawn = send(
            &format!("/api/v1/accounts/{alice}/unfollow"),
            2,
            "",
            "unfollow",
        );
        assert_eq!(withdrawn["following"], false);
        assert_eq!(withdrawn["requested"], false);
        read(id, 4, 404);
        read(&history, 4, 404);
        assert_eq!(mutate("DELETE", id, 1, "", &[200]), post);
        read(id, 3, 404);
        read(&history, 3, 404);
        id.to_owned()
    };
    let first = run("repeat", "");
    let start = server.terminate();
    server.assert_drained(start, &mut admin).await;
    let _restarted = serving(&cluster.address(5432), "one.test");
    read(&first, 3, 404);
    read(&format!("{first}/history"), 3, 404);
    // A replacement request needs its generation to prevent stale approvals.
    assert_ne!(first, run("repeat-after-restart", "?request_id=2"));
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn status_visibility() {
    use status_http::{mutate, read, send};
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, carol]) = local_accounts().await;
    defer_home(&mut admin).await;
    grant(&mut admin, alice, 1, "write").await;
    grant(&mut admin, bob, 2, "write").await;
    grant(&mut admin, alice, 3, "read").await;
    grant(&mut admin, bob, 4, "read:statuses").await;
    grant(&mut admin, carol, 5, "read").await;
    let publish = |visibility: &str, key: &str| {
        send(
            "/api/v1/statuses",
            1,
            &format!("status=first+version&visibility={visibility}"),
            key,
        )["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    send(&format!("/api/v1/accounts/{alice}/follow"), 2, "", "follow");
    let id = publish("private", "repeat");
    assert_eq!(id, publish("private", "repeat"));
    for key in [0, 4, 5] {
        read(&id, key, 404);
    }
    read(&id, 3, 200);
    read(&id, 1, 403);
    read(&id, 9, 401);
    send(
        &format!("/api/v1/follow_requests/{bob}/authorize"),
        1,
        "",
        "approve",
    );
    let status = read(&id, 4, 200);
    assert_eq!(status["id"], id);
    assert_eq!(status["account"]["id"], alice.to_string());
    assert_eq!(status["visibility"], "private");
    assert_eq!(status["content"], "<p>first version</p>");
    assert_eq!(status["favourited"], false);
    read(&id, 5, 404);
    let history = format!("{id}/history");
    assert_eq!(read(&history, 4, 200).as_array().unwrap().len(), 1);
    grant(&mut admin, carol, 10, "write:statuses").await;
    let put = |id: &str, key, body: &str, expected| mutate("PUT", id, key, body, &[expected]);
    let delete = |id: &str, key, expected| mutate("DELETE", id, key, "", &[expected]);
    let edit = |key, body: &str, expected| put(&id, key, body, expected);
    edit(10, "status=forged", 404);
    edit(3, "status=read", 403);
    edit(1, "status=new&visibility=public", 422);
    edit(1, r#"{"status":" "}"#, 422);
    // This token cannot read, so it only gets the ID.
    let edited = edit(1, "status=second+version", 200);
    assert_eq!(edited, serde_json::json!({"id":id}));
    let latest = read(&id, 4, 200);
    for field in ["id", "url", "uri", "created_at", "visibility"] {
        assert_eq!(latest[field], status[field]);
    }
    assert_eq!(latest["content"], "<p>second version</p>");
    let versions = read(&history, 4, 200);
    assert_eq!(versions.as_array().unwrap().len(), 2);
    assert_eq!(versions[0]["created_at"], status["created_at"]);
    assert_eq!(versions[1]["created_at"], latest["edited_at"]);
    assert_eq!(versions[0]["content"], status["content"]);
    assert_eq!(versions[1]["content"], latest["content"]);
    assert!(versions[0].get("source_text").is_none());
    read(&history, 5, 404);
    read(&history, 0, 404);
    std::thread::scope(|scope| {
        scope.spawn(|| edit(1, r#"{"status":"<a>"}"#, 200));
        scope.spawn(|| edit(1, "status=b", 200));
    });
    let race = read(&history, 4, 200);
    assert_eq!(race.as_array().unwrap().len(), 4);
    assert_eq!(race[1], versions[1]);
    let mut texts = [
        race[2]["content"].as_str().unwrap(),
        race[3]["content"].as_str().unwrap(),
    ];
    texts.sort();
    assert_eq!(texts, ["<p>&lt;a&gt;</p>", "<p>b</p>"]);
    assert_eq!(race[3]["content"], read(&id, 4, 200)["content"]);
    let post_id = id.parse::<i64>().unwrap();
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM fedis.jobs j JOIN fedis.post_events e ON j.work_id=e.id WHERE e.post_id=$1 AND j.kind IN ('home','notifications')").bind(post_id).fetch_one(&mut admin).await.unwrap(),8);
    // Reach the revision limit across two post quota windows.
    for version in 4..64 {
        if version == 32 {
            sqlx::query("UPDATE fedis.abuse_counts SET expires_at=now()")
                .execute(&mut admin)
                .await
                .unwrap();
        }
        edit(1, &format!("status=more{version}"), 200);
    }
    edit(1, "status=overflow", 422);
    assert_eq!(read(&history, 4, 200).as_array().unwrap().len(), 64);
    delete(&id, 2, 404);
    delete(&id, 3, 403);
    // Fail the second enqueue after cleanup and verify the whole mutation rolls back.
    sqlx::query("ALTER TABLE fedis.jobs ADD CONSTRAINT fail_removal CHECK (kind <> 'notifications') NOT VALID")
        .execute(&mut admin).await.unwrap();
    delete(&id, 1, 503);
    sqlx::query("ALTER TABLE fedis.jobs DROP CONSTRAINT fail_removal")
        .execute(&mut admin)
        .await
        .unwrap();
    assert_eq!(read(&history, 4, 200).as_array().unwrap().len(), 64);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM fedis.jobs WHERE kind IN ('home','notifications')"
        )
        .fetch_one(&mut admin)
        .await
        .unwrap(),
        128
    );
    let mut tx = sqlx::Connection::begin(&mut admin).await.unwrap();
    sqlx::query("UPDATE fedis.jobs SET run_at=now() WHERE id=(SELECT min(id) FROM fedis.jobs WHERE kind='home')")
        .execute(&mut *tx).await.unwrap();
    let stale: (i64, i64) =
        sqlx::query_as("SELECT job_id,generation FROM fedis.claim_jobs('home',1)")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    tx.commit().await.unwrap();
    send(
        &format!("/api/v1/accounts/{alice}/unfollow"),
        2,
        "",
        "unfollow",
    );
    read(&id, 4, 404);
    read(&history, 4, 404);
    read(&id, 3, 200);
    read(&history, 3, 200);
    assert_eq!(delete(&id, 1, 200), serde_json::json!({"id":id}));
    read(&id, 3, 404);
    read(&history, 3, 404);
    delete(&id, 1, 404);
    edit(1, "status=late", 404);
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT fedis.finish_job($1,$2,0)")
            .bind(stale.0)
            .bind(stale.1)
            .fetch_one(&mut admin)
            .await
            .unwrap()
    );
    let retry = post_with_headers(
        "/api/v1/statuses",
        "application/x-www-form-urlencoded",
        "status=first+version&visibility=private",
        &format!(
            "Authorization: Bearer {:064x}\r\nIdempotency-Key: repeat\r\n",
            1
        ),
    );
    assert!(retry.starts_with("HTTP/1.1 403 "));
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT author_id=$2 AND object_uri=$3 AND version=65 AND deleted_at IS NOT NULL
            AND NOT EXISTS (SELECT FROM fedis.post_revisions WHERE post_id=$1)
            AND (SELECT count(*) FROM fedis.post_events WHERE post_id=$1)=65
            AND (SELECT array_agg(e.version ORDER BY e.version)
                FROM fedis.jobs j JOIN fedis.post_events e ON j.work_id=e.id
                WHERE e.post_id=$1 AND j.kind IN ('home','notifications'))=ARRAY[65,65]::bigint[]
         FROM fedis.posts WHERE id=$1"
        )
        .bind(post_id)
        .bind(alice)
        .bind(status["uri"].as_str().unwrap())
        .fetch_one(&mut admin)
        .await
        .unwrap()
    );

    send(&format!("/api/v1/accounts/{alice}/follow"), 2, "", "again");
    send(
        &format!("/api/v1/follow_requests/{bob}/authorize?request_id=2"),
        1,
        "",
        "accept",
    );
    let id = publish("private", "permissions");
    let history = format!("{id}/history");
    read(&id, 4, 200);
    let direct = publish(
        &format!("direct&recipient_ids[]={bob}&recipient_ids[]={carol}"),
        "dm",
    );
    let dm = read(&direct, 4, 200);
    assert_eq!(dm["visibility"], "direct");
    // The recipients of a private mention know each other.
    let named = |post: &serde_json::Value| post["mentions"].as_array().unwrap().len();
    assert_eq!(named(&dm), 2);
    assert!(dm.get("recipient_ids").is_none());
    let silent = publish(
        &format!("private&recipient_ids[]={bob}&recipient_ids[]={carol}"),
        "silent",
    );
    assert_eq!(named(&read(&silent, 4, 200)), 0);
    read(&direct, 0, 404);
    let raced = publish(&format!("direct&recipient_ids[]={bob}"), "race");
    std::thread::scope(|scope| {
        scope.spawn(|| mutate("PUT", &raced, 1, "status=racing", &[200, 404]));
        delete(&raced, 1, 200);
    });
    read(&raced, 3, 404);
    read(&format!("{raced}/history"), 3, 404);
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM fedis.post_recipients WHERE post_id=$1)"
        )
        .bind(raced.parse::<i64>().unwrap())
        .fetch_one(&mut admin)
        .await
        .unwrap()
    );
    let public = publish("public", "open");
    assert!(read(&public, 0, 200).get("favourited").is_none());
    read(&public, 9, 401);
    read(&publish("unlisted", "quiet"), 0, 200);
    sqlx::query("INSERT INTO fedis.membership_permissions SELECT id,'read_followers_only',false FROM fedis.account_memberships WHERE account_id=$1")
        .bind(bob).execute(&mut admin).await.unwrap();
    read(&id, 4, 401);
    grant(&mut admin, bob, 6, "read").await;
    read(&id, 6, 404);
    read(&history, 6, 404);
    read(&direct, 6, 200);
    sqlx::query("UPDATE fedis.account_memberships SET role='editor' WHERE account_id=$1")
        .bind(bob)
        .execute(&mut admin)
        .await
        .unwrap();
    sqlx::query("DELETE FROM fedis.membership_permissions WHERE permission='read_followers_only'")
        .execute(&mut admin)
        .await
        .unwrap();
    grant(&mut admin, bob, 7, "read:statuses").await;
    read(&public, 7, 200);
    read(&id, 7, 404);
    read(&direct, 7, 404);
    sqlx::query("INSERT INTO fedis.membership_permissions SELECT id,'read_followers_only',true FROM fedis.account_memberships WHERE account_id=$1")
        .bind(bob).execute(&mut admin).await.unwrap();
    grant(&mut admin, bob, 8, "read").await;
    read(&id, 8, 200);
    send(&format!("/api/v1/accounts/{bob}/block"), 1, "", "block");
    read(&id, 8, 404);
    read(&public, 8, 404);
    read(&history, 8, 404);
    sqlx::query("INSERT INTO fedis.membership_permissions SELECT id,'edit_public',false FROM fedis.account_memberships WHERE account_id=$1")
        .bind(alice).execute(&mut admin).await.unwrap();
    grant(&mut admin, alice, 11, "write:statuses").await;
    delete(&public, 11, 403);
    put(&public, 11, "status=forbidden", 403);
    assert_eq!(
        read(&format!("{public}/history"), 0, 200)
            .as_array()
            .unwrap()
            .len(),
        1
    );
    sqlx::query("UPDATE fedis.accounts SET suspended=true WHERE id=$1")
        .bind(alice)
        .execute(&mut admin)
        .await
        .unwrap();
    read(&public, 0, 404);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn webfinger() {
    let _port = HTTP_PORT.lock().await;
    let cluster = Cluster::for_binary();
    let mut admin = provision(&cluster).await;
    migrate(&cluster.primary().username("fedis_migrator"), "one.test")
        .await
        .unwrap();
    let _server = serving(&cluster.address(5432), "one.test");
    sqlx::query("SELECT fedis.provision_owner('private@one.test','alice',$1)")
        .bind(&[1u8; 32][..])
        .execute(&mut admin)
        .await
        .unwrap();
    let alice = "/.well-known/webfinger?resource=acct%3Aalice%40one.test";
    let missing = probe_response("/.well-known/webfinger?resource=acct:unknown@one.test", 404);
    assert!(missing.ends_with("\r\n\r\n"));
    probe(alice, 404);
    sqlx::query(
        "UPDATE fedis.users SET state='active',handoff_digest=NULL,handoff_expires_at=NULL",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    let check = |path, name: &str| {
        let page = format!("https://one.test/@{name}");
        let response = probe_response(path, 200);
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(
            headers
                .lines()
                .any(|line| line.eq_ignore_ascii_case("content-type: application/jrd+json"))
        );
        // Mastodon's page asks from the visitor's browser.
        assert!(
            headers
                .lines()
                .any(|line| line.eq_ignore_ascii_case("access-control-allow-origin: *"))
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(body).unwrap(),
            serde_json::json!({
                "subject": format!("acct:{name}@one.test"),
                "aliases":[page,"https://one.test/users/alice"],
                "links":[{"rel":"self","type":"application/activity+json","href":"https://one.test/users/alice"},
                    {"rel":"http://webfinger.net/rel/profile-page","type":"text/html","href":page}]
            })
        );
    };
    check(alice, "alice");
    probe(
        "/.well-known/webfinger?resource=acct:alice@hostile.test",
        404,
    );
    probe("/.well-known/webfinger", 400);
    probe(&format!("{alice}&resource=acct:alice@one.test"), 400);
    sqlx::query("UPDATE fedis.accounts SET username='jo'")
        .execute(&mut admin)
        .await
        .unwrap();
    probe(alice, 404);
    let jo = "/.well-known/webfinger?resource=acct:jo@one.test";
    check(jo, "jo");
    sqlx::query("UPDATE fedis.accounts SET suspended=true")
        .execute(&mut admin)
        .await
        .unwrap();
    probe(jo, 404);
    sqlx::raw_sql(
        "UPDATE fedis.accounts SET suspended=false; UPDATE fedis.users SET state='disabled'",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    probe(jo, 404);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn actor_fetch_policy() {
    let _port = HTTP_PORT.lock().await;
    let cluster = Cluster::for_binary();
    let mut admin = provision(&cluster).await;
    migrate(&cluster.primary().username("fedis_migrator"), "one.test")
        .await
        .unwrap();
    sqlx::raw_sql(
        "SELECT fedis.provision_owner('alice@one.test','alice',repeat('x',32)::bytea);
        SELECT fedis.provision_owner('mallory@one.test','mallory',repeat('y',32)::bytea);
        UPDATE fedis.users SET state='active',handoff_digest=NULL,handoff_expires_at=NULL;
        UPDATE fedis.accounts SET locked=true,suspended=username='mallory';
        INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,source_text,content_html,audience)
        SELECT v.id,a.id,i.actor_uri||'/statuses/'||v.id,'https://one.test/@'||name||'/'||v.id,now(),now(),'x','x',audience
        FROM (VALUES (70001,'alice','public'),(70002,'alice','direct'),(70003,'mallory','public')) v(id,name,audience)
        JOIN fedis.accounts a ON a.username=name JOIN fedis.account_ids i ON i.id=a.id;",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    let fetch = |path: &str, headers: &str| {
        let mut socket = TcpStream::connect(HTTP).unwrap();
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        write!(
            socket,
            "GET {path} HTTP/1.1\r\nHost: one.test\r\n{headers}Connection: close\r\n\r\n"
        )
        .unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        response
    };
    let address = cluster.address(5432);
    let application = "/.well-known/webfinger?resource=acct%3Aone.test%40one.test";
    {
        let _server = serving(&address, "one.test");
        probe(application, 404);
        assert!(fetch("/users/alice", "").starts_with("HTTP/1.1 404 "));
        assert!(fetch("/users/alice", "Accept: text/html\r\n").starts_with("HTTP/1.1 302 "));
    }
    for mode in ["actors", "none"] {
        let _server = wait_for_server(configured(
            &address,
            "one.test",
            "serve",
            &[
                ("FEDIS_ACTOR_KEY", &"ab".repeat(32)),
                ("FEDIS_AUTHORIZED_FETCH", mode),
            ],
        ));
        let jrd = probe_response(application, 200);
        let doc: serde_json::Value =
            serde_json::from_str(jrd.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(
            doc,
            serde_json::json!({
                "subject":"acct:one.test@one.test",
                "links":[{"rel":"self","type":"application/activity+json","href":"https://one.test/actor"}]
            })
        );
        probe(
            "/.well-known/webfinger?resource=acct:other.test@one.test",
            404,
        );
        probe(
            "/.well-known/webfinger?resource=acct:other.test@other.test",
            404,
        );
        probe(&format!("{application}&resource=acct:alice@one.test"), 400);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.actor_keys")
                .fetch_one(&mut admin)
                .await
                .unwrap(),
            0
        );
        let jrd = probe_response("/.well-known/webfinger?resource=acct:alice@one.test", 200);
        let doc: serde_json::Value =
            serde_json::from_str(jrd.split_once("\r\n\r\n").unwrap().1).unwrap();
        let actor = &doc["links"][0]["href"];
        let path = actor
            .as_str()
            .unwrap()
            .strip_prefix("https://one.test")
            .unwrap();
        for inbox in ["/inbox", "/users/alice/inbox", "/actor/inbox"] {
            assert!(post(inbox, "application/activity+json", "{}").starts_with("HTTP/1.1 401 "));
        }
        assert!(fetch(path, "Signature: invalid\r\n").starts_with("HTTP/1.1 401 "));
        assert!(fetch(path, "Host: evil.test\r\n").starts_with("HTTP/1.1 401 "));
        let response = fetch(path, "");
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(headers.contains("cache-control: no-store"));
        if mode == "actors" {
            assert!(headers.starts_with("HTTP/1.1 401 "));
            assert!(body.is_empty());
            assert!(fetch("/actor", "").starts_with("HTTP/1.1 401 "));
        } else {
            assert!(headers.starts_with("HTTP/1.1 200 "));
            assert!(headers.contains("content-type: application/activity+json"));
            let doc: serde_json::Value = serde_json::from_str(body).unwrap();
            assert_eq!(doc["id"], *actor);
            assert_eq!(doc["manuallyApprovesFollowers"], true);
            assert_eq!(doc["publicKey"]["owner"], *actor);
            assert!(fetch("/actor", "").contains("Application"));
        }
        // Browsers go to the page. Nothing but the path decides where that is.
        let browser = "Accept: text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8\r\n";
        let peer = "Accept: application/activity+json, text/html;q=0.1\r\n";
        let reply = |path: &str, accept: &str| {
            let response = fetch(path, accept);
            let (headers, body) = response.split_once("\r\n\r\n").unwrap();
            let varies = headers
                .lines()
                .filter_map(|line| line.strip_prefix("vary: "))
                .any(|value| value == "Accept");
            assert!(varies, "{path} {headers}");
            // Axum and Hyper add their headers in either order.
            let (status, rest) = headers.split_once("\r\n").unwrap();
            let mut lines: Vec<_> = rest.lines().filter(|l| !l.starts_with("date: ")).collect();
            lines.sort_unstable();
            (format!("{status}\n{}", lines.join("\n")), body.to_owned())
        };
        // Present, hidden, suspended and missing targets
        let targets = [
            "alice/statuses/70001",
            "alice/statuses/70002",
            "mallory/statuses/70003",
            "nobody/statuses/70004",
            "alice",
            "mallory",
            "nobody",
        ];
        for target in targets {
            let page = format!("/@{}", target.replace("/statuses/", "/"));
            let (headers, body) = reply(&format!("/users/{target}"), browser);
            assert!(headers.starts_with("HTTP/1.1 302 "), "{headers}");
            assert!(body.is_empty());
            assert_eq!(
                headers.replace(&format!("location: {page}\n"), ""),
                reply("/users/nobody", browser)
                    .0
                    .replace("location: /@nobody\n", "")
            );
            // Peers get the same answer at both addresses, whatever it is.
            let there = reply(&format!("/users/{target}"), peer);
            assert_eq!(reply(&page, peer), there);
            assert_eq!(reply(&format!("/users/{target}"), ""), there);
            let readable = mode == "none" && matches!(target, "alice" | "alice/statuses/70001");
            if readable {
                let doc: serde_json::Value = serde_json::from_str(&there.1).unwrap();
                assert_eq!(doc["url"], format!("https://one.test{page}"));
            }
            let status = match mode {
                "actors" => 401,
                _ if readable => 200,
                _ => 404,
            };
            assert!(there.0.starts_with(&format!("HTTP/1.1 {status} ")));
        }
        assert!(fetch("/users/alice/inbox", browser).starts_with("HTTP/1.1 405 "));
        assert!(
            fetch("/users/Alice", browser).starts_with(if mode == "actors" {
                "HTTP/1.1 401 "
            } else {
                "HTTP/1.1 404 "
            })
        );
    }
}

async fn deliver(db: &mut sqlx::PgConnection) -> serde_json::Value {
    let (job, token, item): (i64, i64, i64) =
        sqlx::query_as("SELECT * FROM fedis.claim_deliveries(1)")
            .fetch_one(&mut *db)
            .await
            .unwrap();
    let body: Option<String> =
        sqlx::query_scalar("SELECT payload FROM fedis.delivery_target($1,$2,$3)")
            .bind(job)
            .bind(token)
            .bind(item)
            .fetch_optional(&mut *db)
            .await
            .unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT fedis.finish_delivery($1,$2,$3)")
            .bind(job)
            .bind(token)
            .bind(if body.is_some() { "sent" } else { "permanent" })
            .fetch_one(db)
            .await
            .unwrap()
    );
    serde_json::from_str(body.as_deref().unwrap_or("null")).unwrap()
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn remote_follows() {
    use serde_json::{Value, json};
    const ALICE: &str = "https://author.test/ap/users/42";
    const BOB: &str = "https://one.test/users/bob";
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [_, bob, _]) = local_accounts().await;
    grant(&mut db, bob, 2, "write:follows").await;
    let alice: i64 = sqlx::query_scalar(
        "SELECT fedis.cache_actor($1,'alice','author.test',
        'key','pem','https://author.test/ap/users/42/inbox',NULL)",
    )
    .bind(ALICE)
    .fetch_one(&mut db)
    .await
    .unwrap();
    let change = |op: &str| {
        let response = post_with_headers(
            &format!("/api/v1/accounts/{alice}/{op}"),
            "application/json",
            "{}",
            &format!("Authorization: Bearer {:064x}\r\n", 2),
        );
        assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
        serde_json::from_str::<Value>(response.split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    // Exercise admission and the real worker, including terminal cleanup of
    // forged, stale and duplicate receipts. Only new decisions reserve an ID.
    async fn decide(db: &mut sqlx::PgConnection, sender: &str, doc: Value) -> bool {
        let count =
            || sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.incoming_activities");
        let before = count().fetch_one(&mut *db).await.unwrap();
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT fedis.accept_inbox($1,'key',$2,$3)",)
                .bind(sender)
                .bind(format!("{BOB}/inbox"))
                .bind(doc.to_string().as_bytes())
                .fetch_one(&mut *db)
                .await
                .unwrap()
        );
        tokio::time::timeout(LIMIT, async {
            while sqlx::query_scalar::<_,bool>(
                "SELECT EXISTS(SELECT FROM fedis.inbox) OR EXISTS(SELECT FROM fedis.jobs WHERE kind='incoming_response')"
            ).fetch_one(&mut *db).await.unwrap() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }).await.expect("inbox work was not completed");
        count().fetch_one(db).await.unwrap() == before + 1
    }
    let decision = |kind: &str, object: &Value, n: i32| json!({"type":kind,"actor":ALICE,"object":object,"id":format!("{ALICE}#decisions/{n}")});
    let active = || sqlx::query_scalar::<_, bool>("SELECT active FROM fedis.local_follows");
    assert_eq!(change("follow")["requested"], true);
    assert_eq!(change("follow")["requested"], true);
    let mut first = deliver(&mut db).await;
    assert_eq!(
        first.as_object_mut().unwrap().remove("@context").unwrap(),
        "https://www.w3.org/ns/activitystreams"
    );
    assert_eq!(
        first,
        json!({"actor":BOB,"type":"Follow","object":ALICE,"id":first["id"]})
    );
    assert!(decide(&mut db, ALICE, decision("Reject", &first, 1)).await);
    assert_eq!(active().fetch_optional(&mut db).await.unwrap(), None);

    change("follow");
    let old = deliver(&mut db).await;
    assert_eq!(change("unfollow")["requested"], false);
    change("unfollow");
    assert_eq!(active().fetch_optional(&mut db).await.unwrap(), None);
    let undo = deliver(&mut db).await;
    assert_eq!(undo["type"], "Undo");
    assert_eq!(undo["object"]["id"], old["id"]);

    change("follow");
    let current = deliver(&mut db).await;
    assert_ne!(old["id"], current["id"]);
    for kind in ["Accept", "Reject"] {
        assert!(!decide(&mut db, ALICE, decision(kind, &old, 2)).await);
    }
    let accept = decision("Accept", &current, 3);
    assert!(!decide(&mut db, "https://author.test/ap/users/8", accept.clone()).await);
    let mut forged = accept.clone();
    forged["object"]["actor"] = json!("https://one.test/users/carol");
    assert!(!decide(&mut db, ALICE, forged).await);
    assert!(!decide(&mut db, ALICE, decision("Accept", &current, 1)).await);
    assert!(!active().fetch_one(&mut db).await.unwrap());
    assert!(decide(&mut db, ALICE, accept.clone()).await);
    assert!(!decide(&mut db, ALICE, accept).await);
    assert!(!decide(&mut db, ALICE, decision("Reject", &current, 4)).await);
    assert!(active().fetch_one(&mut db).await.unwrap());
    assert_eq!(change("follow")["following"], true);
    assert_eq!(change("unfollow")["following"], false);
    assert_eq!(deliver(&mut db).await["object"]["id"], current["id"]);
    change("follow");
    change("unfollow");
    assert!(deliver(&mut db).await.is_null());
    assert_eq!(deliver(&mut db).await["type"], "Undo");

    change("follow");
    let last = deliver(&mut db).await;
    assert!(decide(&mut db, ALICE, decision("Accept", &last["id"], 5)).await);
    let delete = json!({"type":"Delete","actor":ALICE,"id":format!("{ALICE}/n#delete"),
        "object":{"type":"Tombstone","id":format!("{ALICE}/n")}});
    assert!(!decide(&mut db, "https://author.test/ap/users/8", delete.clone()).await);
    assert!(decide(&mut db, ALICE, delete.clone()).await);
    assert!(!decide(&mut db, ALICE, delete).await);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT uri FROM fedis.deleted_notes")
            .fetch_one(&mut db)
            .await
            .unwrap(),
        format!("{ALICE}/n")
    );
    sqlx::query("UPDATE fedis.accounts SET suspended=true WHERE id=$1")
        .bind(alice)
        .execute(&mut db)
        .await
        .unwrap();
    assert_eq!(change("unfollow")["following"], false);
    assert_eq!(active().fetch_optional(&mut db).await.unwrap(), None);
    assert!(deliver(&mut db).await.is_null());
    support::check_counts(&mut db).await;
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn incoming_follows() {
    use serde_json::{Value, json};
    const REMOTE: &str = "https://peer.test/users/sam";
    const LOCAL: &str = "https://one.test/users/alice";
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, _, _]) = local_accounts().await;
    grant(&mut db, alice, 1, "write:follows").await;
    grant(&mut db, alice, 2, "read").await;
    let peer: i64 = sqlx::query_scalar(
        "SELECT fedis.cache_actor($1,'sam','peer.test','key','pem',$1 || '/inbox',NULL)",
    )
    .bind(REMOTE)
    .fetch_one(&mut db)
    .await
    .unwrap();
    async fn receive(db: &mut sqlx::PgConnection, doc: &Value, target: &str) -> bool {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO fedis.inbox(sender,key_id,target,body)
             VALUES($1,'key',$2,$3) RETURNING id",
        )
        .bind(doc["actor"].as_str().unwrap())
        .bind(format!("{target}/inbox"))
        .bind(doc.to_string().as_bytes())
        .fetch_one(&mut *db)
        .await
        .unwrap();
        sqlx::query_scalar("SELECT fedis.record_follow($1)")
            .bind(id)
            .fetch_one(db)
            .await
            .unwrap()
    }
    let decide = |op: &str, n: u8, key: u8, status: u16| {
        let response = post_with_headers(
            &format!("/api/v1/follow_requests/{peer}/{op}?request_id={n}"),
            "application/json",
            "{}",
            &format!("Authorization: Bearer {key:064x}\r\n"),
        );
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status} ")),
            "{response}"
        );
    };
    let follow = |n: i32| json!({"id":format!("{REMOTE}#f{n}"),"actor":REMOTE,"type":"Follow","object":LOCAL});
    let undo = |object: &Value, n: i32| json!({"id":format!("{REMOTE}#u{n}"),"actor":REMOTE,"type":"Undo","object":object});
    let active = || sqlx::query_scalar::<_, bool>("SELECT active FROM fedis.local_follows");
    assert!(!receive(&mut db, &follow(1), "https://one.test/users/bob").await);
    assert!(receive(&mut db, &follow(1), LOCAL).await);
    assert!(!receive(&mut db, &follow(1), "https://one.test").await);
    let requests = "/api/v1/follow_requests";
    let pending = || feed(requests, 2, 200).1;
    assert_eq!(pending()[0]["acct"], "sam@peer.test");
    assert_eq!(pending()[0]["id"], peer.to_string());
    decide("authorize", 1, 2, 403);
    assert!(!active().fetch_one(&mut db).await.unwrap());
    decide("authorize", 1, 1, 200);
    assert_eq!(pending(), json!([]));
    decide("authorize", 1, 1, 404);
    let response = deliver(&mut db).await;
    assert_eq!(response["type"], "Accept");
    assert_eq!(response["actor"], LOCAL);
    assert_eq!(response["object"], follow(1));
    let mut forged = undo(&follow(1)["id"], 1);
    forged["actor"] = json!("https://peer.test/users/other");
    sqlx::query("SELECT fedis.cache_actor('https://peer.test/users/other','other','peer.test','k','p','https://peer.test/inbox',NULL)").execute(&mut db).await.unwrap();
    assert!(!receive(&mut db, &forged, LOCAL).await);
    assert!(active().fetch_one(&mut db).await.unwrap());
    assert!(receive(&mut db, &undo(&follow(1), 2), LOCAL).await);
    assert!(!receive(&mut db, &follow(1), LOCAL).await);
    assert_eq!(active().fetch_optional(&mut db).await.unwrap(), None);
    assert!(receive(&mut db, &follow(2), "https://one.test").await);
    decide("authorize", 1, 1, 404);
    assert_eq!(pending()[0]["id"], peer.to_string());
    decide("reject", 2, 1, 200);
    assert_eq!(pending(), json!([]));
    let reject = deliver(&mut db).await;
    assert_eq!(reject["type"], "Reject");
    assert_eq!(reject["object"], follow(2));
    assert_eq!(active().fetch_optional(&mut db).await.unwrap(), None);
    assert!(receive(&mut db, &follow(3), LOCAL).await);
    assert!(receive(&mut db, &undo(&follow(3)["id"], 3), LOCAL).await);
    assert_eq!(pending(), json!([]));
    decide("authorize", 3, 1, 404);
    assert_eq!(active().fetch_optional(&mut db).await.unwrap(), None);
    sqlx::query("UPDATE fedis.accounts SET locked=false")
        .execute(&mut db)
        .await
        .unwrap();
    assert!(receive(&mut db, &follow(4), LOCAL).await);
    assert!(!receive(&mut db, &undo(&follow(1), 4), LOCAL).await);
    assert!(active().fetch_one(&mut db).await.unwrap());
    assert!(receive(&mut db, &undo(&follow(4), 5), LOCAL).await);
    assert!(deliver(&mut db).await.is_null());
    assert!(receive(&mut db, &undo(&follow(5)["id"], 6), "https://one.test").await);
    assert!(!receive(&mut db, &follow(5), LOCAL).await);
    assert!(receive(&mut db, &undo(&follow(6), 7), LOCAL).await);
    assert!(!receive(&mut db, &follow(6), LOCAL).await);
    assert_eq!(active().fetch_optional(&mut db).await.unwrap(), None);
    support::check_counts(&mut db).await;
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19, Redis and Mastodon v5.0.4, and free port 8080"]
async fn remote_note() -> Result<(), sqlx::Error> {
    use serde_json::Value;
    use status_http::read;
    let output = Command::new("bash")
        .args(["docs/experiments/mastodon-create.sh", "publish"])
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(output.status.success());
    let mut doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    let actor = doc["actor"].as_str().unwrap().to_owned();
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut db, [_, bob, carol]) = local_accounts().await;
    let pool = sqlx::PgPool::connect_with(cluster.primary().username("fedis_runtime")).await?;
    grant(&mut db, bob, 4, "read").await;
    grant(&mut db, carol, 5, "read").await;
    let alice: i64 = sqlx::query_scalar(
        "SELECT fedis.cache_actor($1,'alice','peer.test','key','pem',$1 || '/inbox',NULL)",
    )
    .bind(&actor)
    .fetch_one(&pool)
    .await?;
    sqlx::query("INSERT INTO fedis.local_follows(follower, followed, active) VALUES($1,$2,true)")
        .bind(bob)
        .bind(alice)
        .execute(&mut db)
        .await?;
    // Start at the authenticated inbox boundary, as in the follow tests.
    let mut inbox = connect(&cluster.primary()).await.unwrap();
    let mut deliver = async |doc: &Value, path: &str| {
        let work: i64 = sqlx::query_scalar(
            "INSERT INTO fedis.inbox(sender,key_id,target,body)
             VALUES($1,'key',$2,$3) RETURNING id",
        )
        .bind(&actor)
        .bind(format!("https://one.test{path}/inbox"))
        .bind(doc.to_string().into_bytes())
        .fetch_one(&mut inbox)
        .await?;
        sqlx::query_scalar::<_, Option<i64>>("SELECT fedis.import_note($1)")
            .bind(work)
            .fetch_one(&pool)
            .await
    };

    let original = doc.clone();
    let post = deliver(&doc, "").await?.unwrap();
    let avatar = format!("https://one.test/api/v1/accounts/{alice}/images/avatar");
    // The first status read can precede every profile lookup.
    let cold = read(&post.to_string(), 4, 200);
    assert_eq!(cold["account"]["avatar"], avatar);
    assert_eq!(cold["account"]["avatar_static"], avatar);
    sqlx::query(
        "INSERT INTO fedis.remote_profiles(subject,handle,details,refreshed)
         SELECT account_id, handle, jsonb_build_object(
            'avatar','https://cdn.test/photo','header','https://cdn.test/banner',
            'display_name','Alice News','note','About Alice','followers_count',123,
            'following_count',45,'statuses_count',67),now()
         FROM fedis.remote_actors WHERE account_id=$1",
    )
    .bind(alice)
    .execute(&mut db)
    .await?;
    sqlx::query("INSERT INTO fedis.home_entries VALUES($1,$2) ON CONFLICT DO NOTHING")
        .bind(bob)
        .bind(post)
        .execute(&mut db)
        .await?;
    let timeline = home("", 4, 200).1;
    assert_eq!(timeline[0]["id"], post.to_string());
    assert_eq!(timeline[0]["account"]["avatar"], avatar);
    assert_eq!(timeline[0]["account"]["avatar_static"], avatar);
    let card = feed(&format!("/api/v1/accounts/{alice}"), 4, 200).1;
    assert_eq!(card["display_name"], "Alice News");
    assert_eq!(card["note"], "About Alice");
    assert_eq!(card["followers_count"], 123);
    assert_eq!(timeline[0]["account"], card);
    assert!(!timeline.to_string().contains("cdn.test"));
    sqlx::query(
        "INSERT INTO fedis.account_decisions(account_id,actor_id,action,reason)
                 VALUES($1,$2,'sensitive','test')",
    )
    .bind(alice)
    .bind(bob)
    .execute(&mut db)
    .await?;
    assert_eq!(home("", 4, 200).1[0]["account"]["avatar"], "");
    sqlx::query("DELETE FROM fedis.account_decisions WHERE account_id=$1")
        .bind(alice)
        .execute(&mut db)
        .await?;
    let files: String =
        sqlx::query_scalar("SELECT documents::text FROM fedis.remote_documents WHERE post_id=$1")
            .bind(post)
            .fetch_one(&mut db)
            .await?;
    let files: Value = serde_json::from_str(&files).unwrap();
    assert_eq!(files[0]["name"], "blue sky");
    assert_eq!(files[0]["url"], doc["object"]["attachment"][0]["url"]);
    assert_eq!(files[0]["mediaType"], "image/png");
    assert_eq!(deliver(&doc, "/users/bob").await?, Some(post));
    let id = post.to_string();
    let status = read(&id, 4, 200);
    assert_eq!(status["account"], card);
    assert_eq!(status["visibility"], "private");
    assert!(
        !status
            .to_string()
            .contains(files[0]["url"].as_str().unwrap())
    );
    assert_eq!(status["uri"], doc["object"]["id"]);
    assert!(!status["uri"].as_str().unwrap().ends_with(&id));
    assert_eq!(status["content"], "<p>a &lt; b</p>");
    let history = format!("{id}/history");
    let versions = read(&history, 4, 200);
    assert_eq!(versions.as_array().unwrap().len(), 1);
    assert_eq!(versions[0]["content"], status["content"]);
    read(&id, 5, 404);
    read(&history, 5, 404);

    doc["object"]["content"] = "<p><a href='javascript:x'>@carol</a><img onerror=x><</p>".into();
    assert_eq!(deliver(&doc, "").await?, None);
    doc["id"] = format!("{actor}/create/2").into();
    doc["object"]["id"] = format!("{actor}/notes/2#n").into();
    doc["object"]["to"] = "https://one.test/users/bob".into();
    assert_eq!(deliver(&doc, "").await?, None);
    doc["to"] = doc["object"]["to"].clone();
    let direct = deliver(&doc, "").await?.unwrap().to_string();
    let status = read(&direct, 4, 200);
    assert_eq!(status["visibility"], "direct");
    assert_eq!(status["content"], "<p>@carol&lt;</p>");
    read(&direct, 5, 404);
    read(&format!("{direct}/history"), 5, 404);

    let mut invalid = doc.clone();
    invalid["object"]["attributedTo"] = "https://peer.test/users/other".into();
    assert_eq!(deliver(&invalid, "").await?, None);
    invalid["object"]["attributedTo"] = actor.clone().into();
    invalid["id"] = format!("{actor}/create/3").into();
    invalid["object"]["id"] = "https://one.test/notes/3".into();
    assert_eq!(deliver(&invalid, "").await?, None);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.posts WHERE source_text IS NULL")
            .fetch_one(&mut db)
            .await?,
        2
    );
    sqlx::query("DELETE FROM fedis.local_follows")
        .execute(&mut db)
        .await?;
    read(&id, 4, 404);
    read(&history, 4, 404);
    sqlx::query(
        "UPDATE fedis.posts SET deleted_at=now(),version=2,url=NULL,published_at=NULL,
                 received_at=NULL,content_html=NULL,spoiler_text=NULL,sensitive=NULL,audience=NULL
                 WHERE id=$1",
    )
    .bind(post)
    .execute(&mut db)
    .await?;
    assert_eq!(deliver(&original, "/users/carol").await?, None);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM fedis.incoming_recipients WHERE recipient=$1"
        )
        .bind(carol)
        .fetch_one(&mut db)
        .await?,
        0
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn mixed_home() {
    use status_http::{mutate, read, send};
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, carol]) = local_accounts().await;
    defer_home(&mut admin).await;
    grant(&mut admin, alice, 1, "write").await;
    grant(&mut admin, bob, 2, "write").await;
    grant(&mut admin, bob, 3, "read:statuses").await;
    home("", 1, 403);
    home("", 9, 401);
    home("?limit=41", 3, 400);
    let publish = |key, visibility: &str, name: &str| {
        send(
            "/api/v1/statuses",
            key,
            &format!("status={name}&visibility={visibility}"),
            name,
        )["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    send(&format!("/api/v1/accounts/{bob}/follow"), 1, "", "follow");
    let own = publish(1, "public", "own");
    grant(&mut admin, alice, 4, "read").await;
    let public = publish(2, "public", "open");
    let private = publish(2, "private", "friends");
    let dm = publish(2, &format!("direct&recipient_ids[]={alice}"), "dm");
    publish(2, &format!("direct&recipient_ids[]={carol}"), "hidden");
    let deleted = publish(2, "public", "gone");
    sqlx::query("INSERT INTO fedis.home_entries SELECT $1,unnest($2::bigint[])")
        .bind(alice)
        .bind(
            [&public, &dm, &deleted]
                .map(|s| s.parse::<i64>().unwrap())
                .to_vec(),
        )
        .execute(&mut admin)
        .await
        .unwrap();
    mutate("DELETE", &deleted, 2, "", &[200]);
    let expected = [&dm, &private, &public, &own].map(|id| read(id, 4, 200));
    let (headers, body) = home("?limit=2", 4, 200);
    assert_eq!(body, serde_json::json!(&expected[..2]));
    assert!(headers.contains(&format!(
        "https://one.test/api/v1/timelines/home?limit=2&max_id={private}"
    )));
    assert!(headers.contains(&format!("min_id={dm}")));
    assert_eq!(home("", 4, 200).1, serde_json::json!(expected));
    assert_eq!(
        home(&format!("?min_id={own}&limit=1"), 4, 200).1,
        serde_json::json!([expected[2]])
    );
    assert_eq!(
        home(&format!("?max_id={private}&since_id={own}"), 4, 200).1,
        serde_json::json!([expected[2]])
    );
    sqlx::query("INSERT INTO fedis.account_memberships(user_id,account_id,role) SELECT user_id,$1,'editor' FROM fedis.account_memberships WHERE account_id=$2").bind(alice).bind(carol).execute(&mut admin).await.unwrap();
    sqlx::query("INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
        SELECT $1,$2,m.id,a.id,a.grant_generation,'https://a.test/end',ARRAY['read']
        FROM fedis.account_memberships m JOIN fedis.oauth_applications a ON a.id>0 WHERE m.account_id=$3 AND m.role='editor'")
        .bind(<sha2::Sha256 as sha2::Digest>::digest(format!("{:064x}",5)).as_slice()).bind(vec![5u8;32]).bind(alice).execute(&mut admin).await.unwrap();
    let editor = [&public, &own].map(|id| read(id, 5, 200));
    assert!(
        editor
            .iter()
            .all(|s| s.get("bookmarked").is_none() && s.get("favourited").is_none())
    );
    assert_eq!(home("", 5, 200).1, serde_json::json!(editor));
    assert_eq!(home("", 4, 200).1, serde_json::json!(expected));
    send(&format!("/api/v1/accounts/{bob}/unfollow"), 1, "", "stop");
    let mut remaining = expected[3].clone();
    assert_eq!(remaining["account"]["following_count"], 1);
    remaining["account"]["following_count"] = 0.into();
    assert_eq!(home("", 4, 200).1, serde_json::json!([remaining]));
    send(&format!("/api/v1/accounts/{bob}/follow"), 1, "", "again");
    send(&format!("/api/v1/accounts/{alice}/block"), 2, "", "block");
    assert_eq!(home("", 4, 200).1, serde_json::json!([remaining]));
}

fn home(query: &str, key: u8, code: u16) -> (String, serde_json::Value) {
    feed(&format!("/api/v1/timelines/home{query}"), key, code)
}

fn feed(path: &str, key: u8, code: u16) -> (String, serde_json::Value) {
    let mut socket = TcpStream::connect(HTTP).unwrap();
    socket.set_read_timeout(Some(LIMIT)).unwrap();
    let auth = if key == 0 {
        String::new()
    } else {
        format!("Authorization: Bearer {key:064x}\r\n")
    };
    write!(
        socket,
        "GET {path} HTTP/1.1\r\nHost: one.test\r\n{auth}Connection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    assert!(
        response.starts_with(&format!("HTTP/1.1 {code} ")),
        "{response}"
    );
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(headers.contains("cache-control: no-store"));
    (
        headers.to_owned(),
        serde_json::from_str::<serde_json::Value>(body).unwrap(),
    )
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn home_by_original_date() {
    use status_http::{mutate, read, send};
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, carol]) = local_accounts().await;
    defer_home(&mut admin).await;
    for (account, key) in [(alice, 1), (bob, 2), (carol, 3)] {
        grant(&mut admin, account, key, "write").await;
    }
    sqlx::query(
        "UPDATE fedis.user_tokens SET scopes=ARRAY['read','write'] WHERE scopes=ARRAY['write']",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    send(&format!("/api/v1/accounts/{bob}/follow"), 1, "", "follow");
    let publish = |key, name: &str| {
        send(
            "/api/v1/statuses",
            key,
            &format!("status={name}&visibility=public"),
            name,
        )["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let boost = |id: &str| {
        mutate("POST", &format!("{id}/reblog"), 2, "", &[200])["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let ids = |query: &str| {
        home(query, 1, 200)
            .1
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let oldest = publish(2, "oldest");
    let old = publish(3, "old");
    let middle = publish(1, "middle");
    let recent = publish(3, "recent");
    let newest = publish(2, "newest");
    // Both wrappers are newer than the top item, in reverse original order.
    let b = boost(&recent);
    let a = boost(&old);
    let standard = [&a, &b, &newest, &middle, &oldest].map(String::as_str);
    let expected = [&newest, &b, &middle, &a, &oldest].map(String::as_str);
    assert_eq!(ids(""), standard);
    assert_eq!(home("", 1, 200).1[0], read(&a, 1, 200));
    assert_eq!(ids("?home_order=original"), expected);
    assert_eq!(ids(""), standard);
    assert!(
        home("?home_order=original&limit=2", 1, 200)
            .0
            .contains("home_order=original")
    );
    home("?home_order=nonsense", 1, 400);
    home("?home_order=original&home_order=activity", 1, 400);
    let order = |choice: &str| {
        patch_credentials(
            1,
            "application/json",
            &format!(r#"{{"source":{{"home_order":"{choice}"}}}}"#),
            200,
        )
    };
    assert_eq!(order("original")["source"]["home_order"], "original");
    assert_eq!(
        feed("/api/v1/preferences", 1, 200).1["reading:home:order"],
        "original"
    );
    assert_eq!(ids("?home_order=activity"), standard);
    assert_eq!(ids(""), expected);
    let (links, first) = home("?limit=2", 1, 200);
    assert_eq!(first[0]["id"], newest);
    assert_eq!(first[1]["id"], b);
    assert_eq!(first[1]["reblog"]["id"], recent);
    assert_eq!(first[1]["created_at"], first[1]["reblog"]["created_at"]);
    assert_ne!(first[1]["created_at"], read(&b, 1, 200)["created_at"]);
    assert!(links.contains(&format!("max_id={b}")));
    assert!(links.contains(&format!("min_id={newest}")));
    assert_eq!(ids(&format!("?max_id={b}&limit=2")), expected[2..4]);
    assert_eq!(ids(&format!("?max_id={a}")), expected[4..]);
    assert_eq!(ids(&format!("?min_id={a}&limit=2")), expected[1..3]);
    assert_eq!(ids(&format!("?since_id={a}&limit=2")), expected[..2]);
    assert_eq!(ids(&format!("?max_id={b}&min_id={a}")), expected[2..3]);
    assert_eq!(
        ids(&format!("?min_id={a}&since_id={middle}")),
        expected[..2]
    );
    assert_eq!(
        ids("?exclude_reblogs=true&limit=3"),
        [&newest, &middle, &oldest].map(String::as_str)
    );
    // The fallback path and the prepared entries must agree.
    sqlx::query("DELETE FROM fedis.home_entries WHERE account_id=$1")
        .bind(alice)
        .execute(&mut admin)
        .await
        .unwrap();
    assert_eq!(ids(""), expected);
    assert_eq!(ids(&format!("?max_id={newest}&limit=1")), expected[1..2]);
    // The original and its boost share the first key but remain distinct.
    send(&format!("/api/v1/accounts/{carol}/follow"), 1, "", "also");
    assert_eq!(ids(&format!("?max_id={b}&limit=1")), [recent.as_str()]);
    assert_eq!(ids(&format!("?min_id={recent}&limit=1")), [b.as_str()]);
    send(&format!("/api/v1/accounts/{carol}/unfollow"), 1, "", "undo");
    mutate("POST", &format!("{recent}/unreblog"), 2, "", &[200]);
    assert_eq!(ids(&format!("?max_id={b}")), expected[2..]);
    assert_eq!(order("activity")["source"]["home_order"], "activity");
    assert_eq!(ids(""), [&a, &newest, &middle, &oldest].map(String::as_str));
    send(&format!("/api/v1/accounts/{bob}/unfollow"), 1, "", "stop");
    assert!(ids(&format!("?home_order=original&max_id={a}")).is_empty());
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn switching_home() {
    use status_http::send;
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut admin, [alice, bob, _]) = local_accounts().await;
    defer_home(&mut admin).await;
    grant(&mut admin, alice, 1, "read").await;
    grant(&mut admin, bob, 2, "write").await;
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids VALUES (75000,'https://peer.test/actor');
        INSERT INTO fedis.accounts(id,kind,username) VALUES(75000,'remote','peer')",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    sqlx::query("INSERT INTO fedis.local_follows(follower,followed,active) VALUES($1,$2,true),($1,75000,true)")
        .bind(alice).bind(bob).execute(&mut admin).await.unwrap();
    let import = |id: i64| {
        sqlx::query("INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,content_html,audience)
        VALUES($1,75000,'https://peer.test/'||$1::bigint,'url',now(),now(),'text','public')").bind(id)
    };
    let publish = |name: &str| {
        send(
            "/api/v1/statuses",
            2,
            &format!("status={name}&visibility=public"),
            name,
        )["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let ids = |query: &str, code: u16| {
        home(query, 1, code)
            .1
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    import(80000).execute(&mut admin).await.unwrap();
    let first = publish("first");
    assert_eq!(ids("", 206), [first.as_str(), "80000"]);
    drop(server);
    import(79000).execute(&mut admin).await.unwrap();
    let _server = serving(&cluster.address(5432), "one.test");
    assert_eq!(ids("", 206), [first.as_str(), "80000", "79000"]);
    assert_eq!(ids("", 200), [first.as_str(), "80000", "79000"]);
    let switch = |pull: bool| {
        sqlx::query("UPDATE fedis.home_authors SET pull=$1 WHERE author=$2")
            .bind(pull)
            .bind(bob)
    };
    switch(true).execute(&mut admin).await.unwrap();
    let second = publish("second");
    assert_eq!(ids("", 200), [second.as_str(), &first, "80000", "79000"]);
    switch(false).execute(&mut admin).await.unwrap();
    let third = publish("third");
    import(79500).execute(&mut admin).await.unwrap();
    for code in [206, 200] {
        assert_eq!(
            ids("", code),
            [third.as_str(), &second, &first, "80000", "79500", "79000"]
        );
    }
    sqlx::query("DELETE FROM fedis.home_entries WHERE account_id=$1")
        .bind(alice)
        .execute(&mut admin)
        .await
        .unwrap();
    assert_eq!(
        ids("", 200),
        [third.as_str(), &second, &first, "80000", "79500", "79000"]
    );
    // A personal redelivery can add a grant without a new post or generation.
    import(80500).execute(&mut admin).await.unwrap();
    sqlx::query("UPDATE fedis.posts SET audience='limited' WHERE id=80500")
        .execute(&mut admin)
        .await
        .unwrap();
    assert!(ids("?since_id=80000&max_id=81000", 200).is_empty());
    sqlx::query("INSERT INTO fedis.post_recipients VALUES(80500,$1,false)")
        .bind(alice)
        .execute(&mut admin)
        .await
        .unwrap();
    assert_eq!(ids("?since_id=80000&max_id=81000", 200), ["80500"]);
    sqlx::query("INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,content_html,audience)
        SELECT n,75000,'https://peer.test/'||n,'url',now(),now(),'text','public' FROM generate_series(81000,81259) n").execute(&mut admin).await.unwrap();
    assert_eq!(
        ids("?max_id=81002&limit=5", 200),
        ["81001", "81000", "80500", "80000", "79500"]
    );
    assert_eq!(
        ids("?min_id=79500&limit=3", 200),
        ["81000", "80500", "80000"]
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.home_entries WHERE account_id=$1")
            .bind(alice)
            .fetch_one(&mut admin)
            .await
            .unwrap(),
        256
    );
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn public_and_profile_feeds() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, carol]) = local_accounts().await;
    grant(&mut admin, alice, 1, "read:statuses").await;
    grant(&mut admin, bob, 2, "write").await;
    grant(&mut admin, carol, 3, "read").await;
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids VALUES (75000,'https://peer.test/actor');
        INSERT INTO fedis.accounts(id,kind,username) VALUES(75000,'remote','peer')",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    sqlx::query("INSERT INTO fedis.local_follows(follower,followed,active) VALUES($1,$2,true),($1,75000,true)")
        .bind(alice).bind(bob).execute(&mut admin).await.unwrap();
    sqlx::query("INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,content_html,audience,source_text)
        SELECT n, CASE WHEN n%2=0 THEN $1::bigint ELSE 75000 END,'https://test/'||n,'url',now(),now(),'text',
        CASE WHEN n<=80002 THEN 'public' WHEN n<=80004 THEN 'unlisted' ELSE 'followers' END,
        CASE WHEN n%2=0 THEN 'text' END FROM generate_series(80001,80024) n").bind(bob).execute(&mut admin).await.unwrap();
    let ids = |path: &str, key| {
        feed(path, key, 200)
            .1
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap().parse::<i32>().unwrap())
            .collect::<Vec<_>>()
    };
    let public = "/api/v1/timelines/public";
    for key in [0, 1] {
        assert_eq!(ids(public, key), [80002, 80001]);
        assert_eq!(ids(&format!("{public}?local=true"), key), [80002]);
        assert_eq!(ids(&format!("{public}?remote=1"), key), [80001]);
    }
    feed(&format!("{public}?local=yes"), 0, 400);
    feed(&format!("{public}?remote=0&remote=1"), 0, 400);
    feed(public, 9, 401);
    feed(public, 2, 403);
    feed(&format!("{public}?local=true&remote=true"), 0, 400);
    let filtered = format!("{public}?remote=true&limit=1");
    let headers = feed(&filtered, 0, 200).0;
    assert!(headers.contains(&format!("https://one.test{filtered}&max_id=80001")));
    assert!(headers.contains(&format!("https://one.test{filtered}&min_id=80001")));
    for (author, last) in [(bob, 80024), (75000, 80023)] {
        let path = format!("/api/v1/accounts/{author}/statuses");
        assert_eq!(ids(&format!("{path}?limit=1"), 0), [last - 20]);
        assert_eq!(ids(&path, 3), [last - 20, last - 22]);
        assert_eq!(
            ids(&format!("{path}?min_id={}&limit=1", last - 4), 1),
            [last - 2]
        );
        assert_eq!(ids(&path, 0), [last - 20, last - 22]);
        assert_eq!(ids(&format!("{path}?limit=1"), 1), [last]);
        assert_eq!(ids(&format!("{path}?max_id={last}&limit=1"), 1), [last - 2]);
        assert!(
            feed(&path, 1, 200)
                .0
                .contains(&format!("https://one.test{path}?limit=20&min_id={last}"))
        );
    }
    sqlx::query("INSERT INTO fedis.local_blocks(blocker,blocked) VALUES($1,$2)")
        .bind(bob)
        .bind(alice)
        .execute(&mut admin)
        .await
        .unwrap();
    assert_eq!(ids(public, 1), [80001]);
    feed(&format!("/api/v1/accounts/{bob}/statuses"), 1, 404);
    sqlx::query("UPDATE fedis.accounts SET suspended=true WHERE id=75000")
        .execute(&mut admin)
        .await
        .unwrap();
    assert_eq!(ids(public, 0), [80002]);
    feed("/api/v1/accounts/75000/statuses", 0, 404);
    feed("/api/v1/accounts/1/statuses", 0, 404);
}

// Follow the Link header from one end of a profile part to the other.
fn walk(path: &str, key: u8, newer: bool) -> Vec<String> {
    follow_pages(path, key, newer)
        .iter()
        .map(|p| p["id"].as_str().unwrap().to_owned())
        .collect()
}

fn follow_pages(path: &str, key: u8, newer: bool) -> Vec<serde_json::Value> {
    let mut seen = Vec::new();
    let mut next = if newer {
        format!("{path}&min_id=1")
    } else {
        path.to_owned()
    };
    loop {
        let (headers, page) = feed(&next, key, 200);
        let serde_json::Value::Array(mut page) = page else {
            unreachable!()
        };
        if newer {
            page.reverse();
        }
        seen.extend(page);
        let rel = if newer { "prev" } else { "next" };
        let Some(link) = headers.lines().find(|l| l.starts_with("link: ")) else {
            break;
        };
        let end = link.find(&format!(">; rel=\"{rel}\"")).unwrap();
        let start = link[..end].rfind("https://one.test").unwrap();
        next = link[start + "https://one.test".len()..end].to_owned();
    }
    if newer {
        seen.reverse();
    }
    seen
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn profile_parts() -> Result<(), sqlx::Error> {
    use status_http::{mutate, read, send};
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut admin, [alice, bob, carol]) = local_accounts().await;
    drop(server);
    let (_root, _server) = serve_with_store(&cluster);
    defer_home(&mut admin).await;
    for (account, key) in [(alice, 1), (bob, 2), (carol, 3)] {
        grant(&mut admin, account, key, "write").await;
    }
    sqlx::raw_sql(
        "UPDATE fedis.user_tokens SET scopes=ARRAY['read','write'];
        INSERT INTO fedis.media(account_id,uploader,kind,state)
            SELECT account_id,id,'image','ready' FROM fedis.account_memberships ORDER BY account_id;
        INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type)
            SELECT 'd'||lpad(id::text,64,'0'),id,version,'full',10,'image/png' FROM fedis.media",
    )
    .execute(&mut admin)
    .await?;
    let publish = |key: u8, text: &str, more: &str| {
        send(
            "/api/v1/statuses",
            key,
            &format!("status={text}&visibility=public{more}"),
            text,
        )["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let picture = |key: u8| {
        let response = post_with_headers(
            "/api/v1/statuses",
            "application/json",
            &format!(r#"{{"status":"picture","visibility":"public","media_ids":["{key}"]}}"#),
            &format!("Authorization: Bearer {key:064x}\r\n"),
        );
        let post: serde_json::Value =
            serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
        post["id"].as_str().unwrap().to_owned()
    };
    // Bob starts a thread, shows a picture and answers Alice. The reference
    // gave the same result for each of these.
    let theirs = publish(1, "theirs", "");
    let first = publish(2, "first", "");
    let second = publish(2, "second", &format!("&in_reply_to_id={first}"));
    let third = publish(2, "third", &format!("&in_reply_to_id={second}"));
    let shown = picture(2);
    let answer = publish(2, "answer", &format!("&in_reply_to_id={theirs}"));
    let more = publish(2, "more", &format!("&in_reply_to_id={answer}"));
    let back = publish(1, "back", &format!("&in_reply_to_id={first}"));
    let inner = publish(2, "inner", &format!("&in_reply_to_id={back}"));
    let boost = send(&format!("/api/v1/statuses/{theirs}/reblog"), 2, "", "boost")["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let below = publish(2, "below", &format!("&in_reply_to_id={boost}"));
    let quote = publish(2, "quote", "");
    sqlx::query(
        "INSERT INTO fedis.post_quotes(post_id,target_uri,target_id,state)
        SELECT $1::text::bigint,object_uri,id,'pending' FROM fedis.posts WHERE id=$2::text::bigint",
    )
    .bind(&quote)
    .bind(&theirs)
    .execute(&mut admin)
    .await?;
    // Then 200 replies cover all of it, some of them to a deleted or an
    // unknown post. Carol posts text only after her picture.
    let gone = publish(1, "gone", "");
    let lost = publish(2, "lost", &format!("&in_reply_to_id={gone}"));
    mutate("DELETE", &gone, 1, "", &[200]);
    mutate("DELETE", &second, 2, "", &[200]);
    let only = picture(3);
    let bulk = "INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,source_text,
            content_html,audience,reply_to_uri)
        SELECT i,$1,u,u,now(),now(),'x','<p>x</p>',CASE WHEN n%50=0 THEN 'followers' ELSE 'public' END,
            CASE WHEN $2 THEN CASE n%3 WHEN 0 THEN 'https://peer.test/unknown'
                ELSE (SELECT object_uri FROM fedis.posts WHERE id=$3::text::bigint) END END
        FROM generate_series(1,200) n
        CROSS JOIN LATERAL (SELECT (SELECT max(id) FROM fedis.posts)+n AS i) x
        CROSS JOIN LATERAL (SELECT 'https://one.test/bulk/'||i AS u) y";
    for (author, replies) in [(bob, true), (carol, false)] {
        sqlx::query(bulk)
            .bind(author)
            .bind(replies)
            .bind(&theirs)
            .execute(&mut admin)
            .await?;
    }
    let path = format!("/api/v1/accounts/{bob}/statuses");
    let ids = |query: &str, key| -> Vec<String> {
        feed(&format!("{path}?{query}"), key, 200)
            .1
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let own = [&quote, &boost, &shown, &third, &first].map(String::clone);
    for key in [0, 1, 2] {
        assert_eq!(ids("exclude_replies=true", key), own);
        assert_eq!(ids("only_media=true", key), [shown.as_str()]);
        assert_eq!(
            ids("only_media=1&exclude_replies=1&limit=1", key),
            [shown.as_str()]
        );
    }
    let media = format!("/api/v1/accounts/{carol}/statuses?only_media=true&limit=1");
    assert_eq!(walk(&media, 0, false), [only.as_str()]);
    assert_eq!(walk(&media, 0, true), [only]);
    // Read every part in both directions and compare it with the whole.
    for key in [0, 2] {
        let all = walk(&format!("{path}?limit=40"), key, false);
        assert_eq!(all.len(), if key == 0 { 206 } else { 210 });
        assert_eq!(walk(&format!("{path}?limit=33"), key, true), all);
        for hidden in [&answer, &more, &inner, &below, &lost] {
            assert!(all.contains(hidden) && !own.contains(hidden));
        }
        let posts: Vec<_> = all.iter().map(|id| read(id, key, 200)).collect();
        type Keep = fn(&serde_json::Value, &[String]) -> bool;
        let parts: [(&str, Keep); 5] = [
            ("exclude_replies=true", |p, own| {
                own.iter().any(|id| p["id"] == **id)
            }),
            ("only_media=true", |p, _| {
                p["media_attachments"] != serde_json::json!([])
            }),
            ("exclude_reblogs=true", |p, _| p["reblog"].is_null()),
            ("exclude_quotes=true", |p, _| p["quote"].is_null()),
            (
                "exclude_replies=true&exclude_reblogs=true&exclude_quotes=true",
                |p, own| {
                    own.iter().any(|id| p["id"] == **id)
                        && p["reblog"].is_null()
                        && p["quote"].is_null()
                },
            ),
        ];
        for (query, keep) in parts {
            let expected: Vec<_> = all
                .iter()
                .zip(&posts)
                .filter(|(_, p)| keep(p, &own))
                .map(|(id, _)| id.clone())
                .collect();
            assert!(
                !expected.is_empty() && expected.len() < all.len(),
                "{query}"
            );
            let limit = if expected.len() > 40 { 40 } else { 2 };
            for newer in [false, true] {
                assert_eq!(
                    walk(&format!("{path}?{query}&limit={limit}"), key, newer),
                    expected,
                    "{query} newer={newer}"
                );
            }
        }
    }
    // An edit moves a post into and out of the media.
    mutate(
        "PUT",
        &shown,
        2,
        r#"{"status":"none","media_ids":[]}"#,
        &[200],
    );
    assert!(ids("only_media=true", 0).is_empty());
    mutate("PUT", &shown, 2, "status=still+none", &[200]);
    assert!(ids("only_media=true", 0).is_empty());
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn hidden_boosts() -> Result<(), sqlx::Error> {
    use status_http::send;
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, carol]) = local_accounts().await;
    defer_home(&mut admin).await;
    grant(&mut admin, alice, 1, "read").await;
    grant(&mut admin, bob, 2, "write").await;
    let publish = |text: &str| {
        send(
            "/api/v1/statuses",
            2,
            &format!("status={text}&visibility=public"),
            text,
        )["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let first = publish("first");
    // Bob boosts 60 posts each by Carol, by Alice, who deletes them, by a
    // suspended person and by somebody on a suspended domain.
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids VALUES (75000,'https://peer.test/sam'),(75001,'https://a.bad.test/pat');
        INSERT INTO fedis.accounts(id,kind,username,suspended)
            VALUES (75000,'remote','sam',true),(75001,'remote','pat',false);
        INSERT INTO fedis.domain_rules(domain,severity,created_by,reject_media,reject_reports,
            obfuscate,private_comment,public_comment) VALUES ('bad.test','suspend',1,false,false,false,'','')",
    )
    .execute(&mut admin)
    .await?;
    sqlx::query(
        "INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,source_text,
            content_html,audience)
        SELECT $1::text::bigint+k*60+n,a,u,u,now(),now(),CASE WHEN a>75001 THEN 'x' END,'<p>x</p>','public'
        FROM unnest(ARRAY[$2,$3,75000,75001]) WITH ORDINALITY v(a,k), generate_series(1,60) n
        CROSS JOIN LATERAL (SELECT 'https://test/o/'||k||'/'||n AS u) x",
    )
    .bind(&first)
    .bind(carol)
    .bind(alice)
    .execute(&mut admin)
    .await?;
    sqlx::query(
        "INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,content_html,
            audience,boost_of_id)
        SELECT id+1000,$1,object_uri||'/boost','x',now(),now(),'','public',id
        FROM fedis.posts WHERE object_uri LIKE 'https://test/o/%'",
    )
    .bind(bob)
    .execute(&mut admin)
    .await?;
    sqlx::query(
        "UPDATE fedis.posts SET deleted_at=now(),version=2,url=NULL,published_at=NULL,received_at=NULL,
            source_text=NULL,content_html=NULL,spoiler_text=NULL,sensitive=NULL,audience=NULL
        WHERE author_id=$1",
    )
    .bind(alice)
    .execute(&mut admin)
    .await?;
    sqlx::query("INSERT INTO fedis.local_blocks(blocker,blocked) VALUES($1,$2)")
        .bind(carol)
        .bind(alice)
        .execute(&mut admin)
        .await?;
    let last = publish("last");
    let base: i64 = first.parse().unwrap();
    let boosts = |k: i64| {
        (1..=60)
            .rev()
            .map(move |n| (base + 1000 + k * 60 + n).to_string())
    };
    let path = format!("/api/v1/accounts/{bob}/statuses");
    let both = |query: &str, key: u8| {
        let seen = walk(&format!("{path}?{query}"), key, false);
        assert_eq!(walk(&format!("{path}?{query}"), key, true), seen, "{query}");
        seen
    };
    // Carol blocked Alice. A visitor still sees the boosts of Carol's posts.
    let visible: Vec<_> = std::iter::once(last.clone())
        .chain(boosts(1))
        .chain(std::iter::once(first.clone()))
        .collect();
    for query in [
        "limit=20",
        "exclude_replies=true&limit=7",
        "exclude_quotes=true&limit=40",
    ] {
        assert_eq!(both(query, 0), visible);
        assert_eq!(both(query, 1), [last.as_str(), first.as_str()]);
    }
    assert_eq!(both("limit=1", 1), [last.as_str(), first.as_str()]);
    let public = format!("/api/v1/timelines/public?local=true&limit=1&max_id={last}");
    assert_eq!(feed(&public, 0, 200).1[0]["id"], visible[1]);
    // Nothing is stored. Without the rule the posts are back at once.
    sqlx::query("DELETE FROM fedis.domain_rules")
        .execute(&mut admin)
        .await?;
    let back: Vec<_> = std::iter::once(last)
        .chain(boosts(4))
        .chain(std::iter::once(first))
        .collect();
    assert_eq!(both("limit=20", 1), back);
    Ok(())
}

/// Read a feed. Name a boost after its original, and count boosts of one
/// original in a row once, because each page shows one of them.
fn sequence(path: &str, key: u8, limit: u8, newer: bool) -> Vec<i64> {
    let mut seen: Vec<i64> = follow_pages(&format!("{path}limit={limit}"), key, newer)
        .iter()
        .map(|post| match post["reblog"]["id"].as_str() {
            Some(original) => -original.parse::<i64>().unwrap(),
            None => post["id"].as_str().unwrap().parse().unwrap(),
        })
        .collect();
    seen.dedup_by(|a, b| a == b && *a < 0);
    seen
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn feeds_read_on() -> Result<(), sqlx::Error> {
    use status_http::send;
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, carol]) = local_accounts().await;
    defer_home(&mut admin).await;
    grant(&mut admin, alice, 1, "read").await;
    grant(&mut admin, bob, 2, "write").await;
    let publish = |text: &str| {
        let body = format!("status=%23news+{text}&visibility=public");
        let post = send("/api/v1/statuses", 2, &body, text);
        post["id"].as_str().unwrap().parse::<i64>().unwrap()
    };
    let first = publish("first");
    // Sam writes on a domain that gets suspended. A hundred and more follow a
    // stranger's post, and Alice follows all of them but not the stranger.
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids VALUES (75000,'https://a.bad.test/sam'),(75001,'https://peer.test/stranger');
        INSERT INTO fedis.accounts(id,kind,username) VALUES (75000,'remote','sam'),(75001,'remote','stranger');
        INSERT INTO fedis.account_ids SELECT 80000+n,'https://peer.test/p'||n FROM generate_series(1,200) n;
        INSERT INTO fedis.accounts(id,kind,username) SELECT 80000+n,'remote','p'||n FROM generate_series(1,200) n;
        INSERT INTO fedis.domain_rules(domain,severity,created_by,reject_media,reject_reports,
            obfuscate,private_comment,public_comment) VALUES ('bad.test','suspend',1,false,false,false,'','')",
    )
    .execute(&mut admin)
    .await?;
    sqlx::query(
        "INSERT INTO fedis.local_follows(follower,followed,active)
        SELECT $1,id,true FROM fedis.accounts WHERE id IN (75000,$2,$3) OR id>80000 AND id<80201",
    )
    .bind(alice)
    .bind(bob)
    .bind(carol)
    .execute(&mut admin)
    .await?;
    for policy in ["none", "list", "followed"] {
        // Carol is followed and in no list.
        sqlx::query(
            "WITH l AS (INSERT INTO fedis.lists(owner_id,title,exclusive,replies_policy)
                VALUES ($1,$3,false,$3) RETURNING id)
            INSERT INTO fedis.list_members(owner_id,list_id,author_id)
            SELECT $1,l.id,followed FROM l,fedis.local_follows WHERE follower=$1 AND followed<>$2",
        )
        .bind(alice)
        .bind(carol)
        .bind(policy)
        .execute(&mut admin)
        .await?;
    }
    let lists: Vec<i64> = sqlx::query_scalar("SELECT id FROM fedis.lists ORDER BY id")
        .fetch_all(&mut admin)
        .await?;
    // From the oldest to the newest: posts by two followed people and Bob's
    // replies to them, the stranger's post, then 200 each of Sam's posts,
    // replies to the stranger, boosts of Sam and boosts of the stranger's post.
    let insert = "INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,source_text,
            content_html,audience,reply_to_uri,boost_of_id)
        SELECT $1+n,author,'https://test/o/'||n,'https://test/o/'||n,now(),now(),
            CASE WHEN author IN ($2,$3) AND boost IS NULL THEN 'x' END,
            CASE WHEN boost IS NULL THEN '<p>'||CASE WHEN author=75000 THEN '#news' ELSE 'x' END||'</p>' ELSE '' END,
            audience,'https://test/o/'||parent,$1+boost";
    for rows in [
        "(VALUES (1,80001,'unlisted',NULL::int,NULL::int),(2,$3,'unlisted',NULL,NULL),(3,$2,'unlisted',1,NULL),
            (4,$2,'unlisted',2,NULL),(10,75001,'public',NULL,NULL)) v(n,author,audience,parent,boost)",
        "(SELECT 1000+n,75000,'public',NULL::int,NULL::int FROM generate_series(1,200) n
            UNION ALL SELECT 2000+n,$2,'unlisted',10,NULL FROM generate_series(1,200) n)
            v(n,author,audience,parent,boost)",
        "(SELECT 3000+n,$2,'public',NULL::int,1000+n FROM generate_series(1,200) n
            UNION ALL SELECT 4000+n,80000+n,'public',NULL,10 FROM generate_series(1,200) n)
            v(n,author,audience,parent,boost)",
    ] {
        // Both parts are constants.
        sqlx::query(sqlx::AssertSqlSafe(format!("{insert} FROM {rows}")))
            .bind(first)
            .bind(bob)
            .bind(carol)
            .execute(&mut admin)
            .await?;
    }
    let last = publish("last");
    // Home prepares one author at a time.
    let rebuild = "SELECT fedis.rebuild_home(token_digest) FROM fedis.user_tokens
        JOIN fedis.account_memberships m ON m.id=membership_id WHERE account_id=$1";
    let mut left = 300;
    while sqlx::query_scalar(rebuild)
        .bind(alice)
        .fetch_one(&mut admin)
        .await?
    {
        left -= 1;
        assert!(left > 0);
    }
    let at = |offsets: &[i64]| -> Vec<i64> {
        let known = |n: &i64| match *n {
            0 => first,
            n if n < 0 => n - first,
            n => first + n,
        };
        std::iter::once(last)
            .chain(offsets.iter().map(known))
            .collect()
    };
    let home = "/api/v1/timelines/home?";
    let original = "/api/v1/timelines/home?home_order=original&";
    let public = "/api/v1/timelines/public?";
    let tag = "/api/v1/timelines/tag/news?";
    let list = |n: usize| format!("/api/v1/timelines/list/{}?", lists[n]);
    let mut feeds = vec![
        (home.to_owned(), at(&[-10, 4, 3, 2, 1, 0])),
        (original.to_owned(), at(&[-10, 4, 3, 2, 1, 0])),
        (format!("{home}exclude_replies=true&"), at(&[-10, 2, 1, 0])),
        (list(0), at(&[-10, 1, 0])),
        (list(1), at(&[-10, 3, 1, 0])),
        (list(2), at(&[-10, 4, 3, 1, 0])),
        (public.to_owned(), at(&[-10, 10, 0])),
        (format!("{public}local=true&"), at(&[0])),
        (
            format!("{public}remote=true&"),
            at(&[-10, 10])[1..].to_vec(),
        ),
        (tag.to_owned(), at(&[0])),
        (format!("{tag}local=true&"), at(&[0])),
        (format!("{tag}remote=true&"), vec![]),
    ];
    let same_for_all = |feeds: &[(String, Vec<i64>)], limits: &[u8]| {
        let check = |(path, expected): &(String, Vec<i64>)| {
            let visitor = path.contains("public") || path.contains("tag");
            for newer in [false, true] {
                for &limit in limits {
                    assert_eq!(
                        sequence(path, 1, limit, newer),
                        *expected,
                        "{path} {limit} {newer}"
                    );
                }
                if visitor {
                    assert_eq!(
                        sequence(path, 0, 20, newer),
                        *expected,
                        "{path} as a visitor"
                    );
                }
            }
        };
        // These are many requests. Nothing is written meanwhile.
        std::thread::scope(|scope| {
            for part in feeds.chunks(feeds.len().div_ceil(4)) {
                scope.spawn(move || part.iter().for_each(check));
            }
        });
    };
    same_for_all(&feeds, &[20, 40]);
    // With one post to a page each boost has a page of its own, so start below.
    for (path, expected) in &feeds {
        let below: Vec<_> = walk(&format!("{path}limit=1&max_id={}", first + 4001), 1, false);
        let expected = expected.iter().filter(|n| **n > 0 && **n != last);
        let expected: Vec<_> = expected.map(i64::to_string).collect();
        assert_eq!(below, expected, "{path}");
    }
    let quote = "INSERT INTO fedis.post_quotes(post_id,target_uri,target_id,state) VALUES($1+10,'x',$1,'denied')";
    sqlx::query(quote).bind(first).execute(&mut admin).await?;
    for filter in ["exclude_reblogs", "exclude_quotes"] {
        let without: Vec<_> = feeds
            .iter()
            .map(|(path, posts)| {
                let keep = |n: &&i64| **n > 0 && (filter == "exclude_reblogs" || **n != first + 10);
                (
                    format!("{path}{filter}=true&"),
                    posts.iter().filter(keep).copied().collect(),
                )
            })
            .collect();
        same_for_all(&without, &[1, 20, 40]);
    }
    // Nothing is stored. Without the rule Sam's posts are back at once.
    sqlx::query("DELETE FROM fedis.domain_rules")
        .execute(&mut admin)
        .await?;
    let boosts = (1..=200).rev().map(|n| -1000 - n);
    let posts = (1..=200).rev().map(|n| 1000 + n);
    let mut by_time = vec![-10];
    by_time.extend(boosts.clone().chain(posts.clone()));
    let mut by_original: Vec<_> = boosts
        .clone()
        .zip(posts.clone())
        .flat_map(|(a, b)| [a, b])
        .collect();
    by_original.push(-10);
    let sam: Vec<_> = posts.collect();
    for (n, (_, expected)) in feeds.iter_mut().enumerate() {
        let rest = expected
            .iter()
            .filter(|n| **n > 0 && **n != last)
            .map(|n| n - first);
        let gap = match n {
            1 => by_original.clone(),
            7 => boosts.clone().collect(),
            8 => std::iter::once(-10).chain(sam.iter().copied()).collect(),
            9 | 11 => sam.clone(),
            10 => vec![],
            _ => by_time.clone(),
        };
        let all: Vec<_> = gap.into_iter().chain(rest).collect();
        *expected = at(&all);
        if n == 8 || n == 11 {
            expected.remove(0);
        }
    }
    // Home without replies has the same source as home.
    feeds.remove(2);
    for (path, expected) in &feeds {
        assert_eq!(sequence(path, 1, 40, false), *expected, "{path}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn cached_list_member() -> Result<(), sqlx::Error> {
    use status_http::send;
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, _, _]) = local_accounts().await;
    grant(&mut db, alice, 1, "write").await;
    grant(&mut db, alice, 2, "read").await;
    let peer: i64 = sqlx::query_scalar(
        "SELECT fedis.cache_actor('https://peer.test/sam','sam','peer.test',
                                 'key','pem','https://peer.test/sam/inbox',NULL)",
    )
    .fetch_one(&mut db)
    .await?;
    sqlx::query("INSERT INTO fedis.local_follows(follower,followed,active) VALUES ($1,$2,true)")
        .bind(alice)
        .bind(peer)
        .execute(&mut db)
        .await?;
    sqlx::query(r#"INSERT INTO fedis.remote_profiles(subject,handle,details,refreshed)
        VALUES ($1,'sam@peer.test','{"note":"Cached bio","followers_count":17,"avatar":"https://peer.test/a.png"}',now())"#)
        .bind(peer).execute(&mut db).await?;
    let list = send("/api/v1/lists", 1, "title=Peers", "peers");
    let path = format!("/api/v1/lists/{}/accounts", list["id"].as_str().unwrap());
    send(&path, 1, &format!("account_ids[]={peer}"), "add");
    let card = feed(&format!("/api/v1/accounts/{peer}"), 2, 200).1;
    assert_eq!(card["note"], "Cached bio");
    assert_eq!(feed(&path, 2, 200).1, serde_json::json!([card]));
    sqlx::query("INSERT INTO fedis.local_blocks VALUES($1,$2)")
        .bind(alice)
        .bind(peer)
        .execute(&mut db)
        .await?;
    assert_eq!(feed(&path, 2, 200).1, serde_json::json!([]));
    assert_eq!(
        feed(&format!("/api/v1/accounts/{peer}/lists"), 2, 200).1,
        serde_json::json!([])
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn exclusive_list() {
    use serde_json::json;
    use status_http::send;
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, carol]) = local_accounts().await;
    defer_home(&mut admin).await;
    for (account, key, scope) in [
        (alice, 1, "write"),
        (bob, 2, "write"),
        (carol, 3, "write"),
        (alice, 4, "read:statuses"),
        (bob, 5, "read"),
        (alice, 6, "read"),
    ] {
        grant(&mut admin, account, key, scope).await;
    }
    for id in [bob, carol] {
        send(&format!("/api/v1/accounts/{id}/follow"), 1, "", "follow");
    }
    let lists = "/api/v1/lists";
    let reverse = format!("/api/v1/accounts/{bob}/lists");
    let other = format!("/api/v1/accounts/{carol}/lists");
    assert_eq!(feed(lists, 6, 200).1, json!([]));
    let list = send("/api/v1/lists", 1, "title=Quiet&exclusive=true", "create");
    let id = list["id"].as_str().unwrap();
    let path = format!("/api/v1/timelines/list/{id}");
    let members = format!("/api/v1/lists/{id}/accounts");
    let second_list = send(lists, 1, "title=Friends&replies_policy=followed", "second");
    let second_members = format!("{lists}/{}/accounts", second_list["id"].as_str().unwrap());
    let both = json!([second_list, list]);
    assert_eq!(feed(lists, 6, 200).1, both);
    assert_eq!(feed(lists, 5, 200).1, json!([]));
    for url in [lists, &members, &reverse] {
        feed(url, 0, 401);
        feed(url, 1, 403);
        feed(url, 4, 403);
    }
    feed(&members, 5, 404);
    feed(&format!("{members}?limit=1&limit=2"), 6, 400);
    assert_eq!(feed(&members, 6, 200).1, json!([]));
    assert_eq!(feed(&reverse, 6, 200).1, json!([]));
    send(&second_members, 1, &format!("account_ids[]={bob}"), "add");
    assert_eq!(feed(&reverse, 6, 200).1, json!([second_list]));
    let add = format!("account_ids[]={bob}&account_ids[]={carol}");
    send(&members, 1, &add, "add");
    assert_eq!(feed(&reverse, 6, 200).1, both);
    assert_eq!(feed(&reverse, 5, 200).1, json!([]));
    assert_eq!(feed(&other, 6, 200).1, json!([list]));
    let (capped, all) = feed(&format!("{members}?limit=1000"), 6, 200);
    assert!(capped.contains(&format!("{members}?limit=40&max_id={bob}")));
    assert_eq!(all.as_array().unwrap().len(), 2);
    assert_eq!(all[0]["id"], carol.to_string());
    assert_eq!(all[1]["id"], bob.to_string());
    assert!(all[1]["source"].is_null());
    let (links, first_page) = feed(&format!("{members}?limit=1"), 6, 200);
    assert!(links.contains(&format!("{members}?limit=1&max_id={carol}")));
    assert_eq!(first_page, json!([all[0]]));
    assert_eq!(
        feed(&format!("{members}?limit=1&max_id={carol}"), 6, 200).1,
        json!([all[1]])
    );
    assert_eq!(
        feed(&format!("{members}?min_id={bob}"), 6, 200).1,
        first_page
    );
    feed(&path, 0, 401);
    feed(&path, 1, 403);
    feed(&path, 5, 404);
    assert!(
        post_with_headers(
            &members,
            "application/x-www-form-urlencoded",
            &add,
            &format!("Authorization: Bearer {:064x}\r\n", 2)
        )
        .starts_with("HTTP/1.1 404 ")
    );
    let publish = |key, name: &str, visibility: &str| {
        send(
            "/api/v1/statuses",
            key,
            &format!("status={name}&visibility={visibility}"),
            name,
        )
    };
    let first = publish(3, "first", "private");
    let second = publish(2, "second", "public");
    let last = publish(3, "last", "unlisted");
    publish(3, "direct", &format!("direct&recipient_ids[]={alice}"));
    sqlx::query("INSERT INTO fedis.home_entries VALUES ($1,$2)")
        .bind(alice)
        .bind(second["id"].as_str().unwrap().parse::<i64>().unwrap())
        .execute(&mut admin)
        .await
        .unwrap();
    assert_eq!(home("", 4, 206).1, json!([]));
    assert_eq!(
        feed("/api/v1/timelines/public", 0, 200).1[0]["id"],
        second["id"]
    );
    let (headers, page) = feed(&format!("{path}?limit=1"), 4, 200);
    let cursor = last["id"].as_str().unwrap();
    assert_eq!(page[0]["id"], last["id"]);
    assert!(headers.contains(&format!("{path}?limit=1&max_id={cursor}")));
    let body = format!("account_ids[]={bob}");
    let mut socket = TcpStream::connect(HTTP).unwrap();
    socket.set_read_timeout(Some(LIMIT)).unwrap();
    write!(socket,"DELETE {members} HTTP/1.1\r\nHost: one.test\r\nAuthorization: Bearer {:064x}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",1,body.len()).unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
    assert_eq!(feed(&members, 6, 200).1, first_page);
    assert_eq!(feed(&reverse, 6, 200).1, json!([second_list]));
    let remaining = feed(&second_members, 6, 200).1;
    assert_eq!(remaining.as_array().unwrap().len(), 1);
    assert_eq!(remaining[0]["id"], bob.to_string());
    assert_eq!(remaining[0]["statuses_count"], 1);
    let next = feed(&format!("{path}?max_id={cursor}"), 4, 200).1;
    assert_eq!(next.as_array().unwrap().len(), 1);
    assert_eq!(next[0]["id"], first["id"]);
    assert_eq!(home("", 4, 200).1[0]["id"], second["id"]);
    send(&format!("/api/v1/accounts/{carol}/unfollow"), 1, "", "stop");
    assert_eq!(feed(&other, 6, 200).1, json!([]));
    assert_eq!(feed(&members, 6, 200).1, json!([]));
    send(&format!("/api/v1/accounts/{carol}/follow"), 1, "", "again");
    assert_eq!(feed(&path, 4, 200).1, json!([]));
    assert_eq!(feed(&members, 6, 200).1, json!([]));
    assert_eq!(feed(lists, 6, 200).1, both);
    sqlx::query("DELETE FROM fedis.user_tokens WHERE code_digest=$1")
        .bind(vec![6u8; 32])
        .execute(&mut admin)
        .await
        .unwrap();
    for url in [lists, &members, &reverse] {
        feed(url, 6, 401);
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn followed_tags() {
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use status_http::send;
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, _]) = local_accounts().await;
    sqlx::query("SELECT fedis.enroll_client(client_id) FROM fedis.oauth_applications WHERE id>0")
        .execute(&mut admin)
        .await
        .unwrap();
    for (account, key, scope) in [
        (alice, 1, "write"),
        (alice, 2, "read:follows"),
        (bob, 3, "read"),
        (alice, 4, "follow"),
        (alice, 5, "read"),
    ] {
        grant(&mut admin, account, key, scope).await;
    }
    let path = "/api/v1/followed_tags";
    feed(path, 0, 401);
    feed(path, 1, 403);
    feed(&format!("{path}?limit=41"), 2, 400);
    feed(&format!("{path}?max_id=1&max_id=2"), 2, 400);
    sqlx::query(
        "INSERT INTO fedis.app_tokens(token_digest,application_id,grant_generation,scopes)
        SELECT $1,id,grant_generation,ARRAY['read'] FROM fedis.oauth_applications WHERE id>0",
    )
    .bind(Sha256::digest(format!("{:064x}", 6)).as_slice())
    .execute(&mut admin)
    .await
    .unwrap();
    feed(path, 6, 422);
    send("/api/v1/tags/CAFE%CC%81/follow", 1, "", "first");
    send("/api/v1/tags/Rust/follow", 1, "", "second");
    send("/api/v1/tags/caf%C3%A9/follow", 1, "", "repeat");
    let all = feed(path, 2, 200).1;
    assert_eq!(all.as_array().unwrap().len(), 2);
    assert_eq!(all[0]["name"], "rust");
    assert_eq!(
        all[1],
        json!({"id":"café","name":"café","url":"https://one.test/tags/caf%C3%A9",
        "following":true,"featuring":false,"history":[]})
    );
    assert_eq!(feed(path, 3, 200).1, json!([]));
    let next = |headers: &str| {
        headers
            .split_once("<https://one.test")
            .unwrap()
            .1
            .split_once(">; rel=\"next\"")
            .unwrap()
            .0
            .to_owned()
    };
    let (headers, page) = feed(&format!("{path}?limit=1"), 4, 200);
    assert_eq!(page, json!([all[0]]));
    let older = next(&headers);
    assert!(older.starts_with(&format!("{path}?limit=1&max_id=")));
    send("/api/v1/tags/rust/unfollow", 1, "", "remove");
    let (headers, page) = feed(&older, 5, 200);
    assert_eq!(page, json!([all[1]]));
    assert_eq!(feed(path, 5, 200).1, page);
    let end = next(&headers);
    let (headers, empty) = feed(&end, 2, 200);
    assert_eq!(empty, json!([]));
    assert!(!headers.contains("link:"));
    send("/api/v1/tags/new/follow", 1, "", "new");
    assert_eq!(
        feed(&end.replace("max_id", "min_id"), 2, 200).1[0]["name"],
        "new"
    );
    sqlx::query("DELETE FROM fedis.user_tokens WHERE token_digest=$1")
        .bind(Sha256::digest(format!("{:064x}", 2)).as_slice())
        .execute(&mut admin)
        .await
        .unwrap();
    feed(path, 2, 401);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn hashtag_feeds() {
    use status_http::{mutate, send};
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, _]) = local_accounts().await;
    defer_home(&mut admin).await;
    grant(&mut admin, alice, 1, "write").await;
    grant(&mut admin, bob, 2, "write").await;
    grant(&mut admin, alice, 3, "read").await;
    let tag = "/api/v1/timelines/tag/CAFE%CC%81";
    let empty = serde_json::json!([]);
    let post = send(
        "/api/v1/statuses",
        2,
        "status=%23Caf%C3%A9+%23CAF%C3%89+%23Rust&visibility=public",
        "open",
    );
    let id = post["id"].as_str().unwrap();
    send(
        "/api/v1/statuses",
        2,
        "status=%23caf%C3%A9&visibility=private",
        "hidden",
    );
    send(
        "/api/v1/statuses",
        2,
        "status=%23caf%C3%A9&visibility=unlisted",
        "quiet",
    );
    let (headers, page) = feed(&format!("{tag}?limit=1&local=true"), 0, 200);
    assert_eq!(page[0]["id"], id);
    assert!(headers.contains(&format!("{tag}?")));
    assert_eq!(feed(tag, 0, 200).1.as_array().unwrap().len(), 1);
    assert_eq!(home("", 3, 200).1, empty);
    assert_eq!(
        send("/api/v1/tags/caf%C3%A9/follow", 1, "", "tag")["following"],
        true
    );
    send("/api/v1/tags/RUST/follow", 1, "", "second");
    let page = home("", 3, 200).1;
    assert_eq!(page.as_array().unwrap().len(), 1);
    assert_eq!(page[0]["id"], id);
    send(&format!("/api/v1/accounts/{bob}/follow"), 1, "", "author");
    assert_eq!(home("", 3, 200).1.as_array().unwrap().len(), 3);
    assert_eq!(feed(tag, 3, 200).1.as_array().unwrap().len(), 1);
    send(&format!("/api/v1/accounts/{bob}/unfollow"), 1, "", "stop");
    mutate("PUT", id, 2, "status=%23New", &[200]);
    assert_eq!(home("", 3, 200).1, empty);
    assert_eq!(feed(tag, 0, 200).1, empty);
    let new = "/api/v1/timelines/tag/new";
    assert_eq!(feed(new, 0, 200).1[0]["id"], id);
    send("/api/v1/tags/new/follow", 1, "", "new");
    assert_eq!(home("", 3, 200).1[0]["id"], id);
    send("/api/v1/tags/new/unfollow", 1, "", "remove");
    assert_eq!(home("", 3, 200).1, empty);
    mutate("DELETE", id, 2, "", &[200]);
    assert_eq!(feed(new, 0, 200).1, empty);
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM fedis.post_tags WHERE post_id=$1)"
        )
        .bind(id.parse::<i64>().unwrap())
        .fetch_one(&mut admin)
        .await
        .unwrap()
    );
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn live_routing() {
    use fedis::live::{
        Change,
        Channel::{Home, List},
        Router, Update, Writer,
    };
    use sha2::{Digest, Sha256};
    use status_http::{mutate, send};
    use tokio::time::timeout;
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut admin, [alice, bob, carol]) = local_accounts().await;
    let pool = sqlx::PgPool::connect_with(cluster.primary().username("fedis_runtime"))
        .await
        .unwrap();
    let mut router = Router::new(pool, "one.test".into());
    let digest = |key: u8| -> [u8; 32] { Sha256::digest(format!("{key:064x}")).into() };
    for (account, key, scope) in [
        (alice, 1, "write"),
        (bob, 2, "write"),
        (alice, 3, "read"),
        (alice, 4, "read:statuses"),
        (carol, 5, "read"),
        (bob, 6, "read"),
        (carol, 7, "write"),
    ] {
        grant(&mut admin, account, key, scope).await;
    }
    for key in [1, 7] {
        send(&format!("/api/v1/accounts/{bob}/follow"), key, "", "follow");
    }
    let list = send("/api/v1/lists", 1, "title=Live", "list");
    let list = list["id"].as_str().unwrap().parse().unwrap();
    send(
        &format!("/api/v1/lists/{list}/accounts"),
        1,
        &format!("account_ids[]={bob}"),
        "add",
    );
    assert!(router.connect(digest(1)).await.is_err());
    let mut writers = vec![];
    for key in [3, 4, 5, 6, 6] {
        let (id, writer) = router.connect(digest(key)).await.unwrap();
        router.subscribe(id, Home).await.unwrap();
        router.subscribe(id, Home).await.unwrap();
        if key == 3 {
            router.subscribe(id, List(list)).await.unwrap();
        }
        if key == 5 {
            assert!(router.subscribe(id, List(list)).await.is_err());
        }
        writers.push(writer);
    }
    let publish = |name: &str, visibility: &str| {
        send(
            "/api/v1/statuses",
            2,
            &format!("status={name}&visibility={visibility}"),
            name,
        )["id"]
            .as_str()
            .unwrap()
            .parse::<i64>()
            .unwrap()
    };
    let change = |post_id, event: &str| {
        Update::Batch(vec![Change {
            target: post_id,
            recipient_id: None,
            staff_member_id: None,
            event: event.into(),
            version: if event == "delete" { 2 } else { 1 },
        }])
    };
    let first = publish("first", "private");
    router.route(change(first, "create")).await;
    // All five writers have pending work. Commit changes before any drains.
    sqlx::query("DELETE FROM fedis.user_tokens WHERE token_digest=$1")
        .bind(digest(4).as_slice())
        .execute(&mut admin)
        .await
        .unwrap();
    sqlx::query("INSERT INTO fedis.membership_permissions SELECT id,'read_followers_only',false FROM fedis.account_memberships WHERE account_id=$1").bind(carol).execute(&mut admin).await.unwrap();
    sqlx::query("INSERT INTO fedis.local_blocks(blocker,blocked) VALUES ($1,$2)")
        .bind(alice)
        .bind(bob)
        .execute(&mut admin)
        .await
        .unwrap();

    let slow = writers.pop().unwrap();
    let (started, mut waiting) = tokio::sync::mpsc::channel(1);
    let stalled = tokio::spawn(slow.run(async move |_| {
        started.send(()).await.unwrap();
        std::future::pending().await
    }));
    timeout(LIMIT, waiting.recv()).await.unwrap().unwrap();
    let collect = |writer: Writer| {
        let (tx, rx) = tokio::sync::mpsc::channel(10);
        tokio::spawn(writer.run(async move |d| tx.send(d).await.map_err(|_| ())));
        rx
    };
    let mut healthy = collect(writers.pop().unwrap());
    assert_eq!(
        timeout(Duration::from_secs(2), healthy.recv())
            .await
            .unwrap()
            .unwrap()
            .event,
        "update"
    );
    assert!(!stalled.is_finished());
    for writer in writers.drain(1..) {
        assert!(
            timeout(LIMIT, collect(writer).recv())
                .await
                .unwrap()
                .is_none()
        );
    }
    let mut blocked = collect(writers.pop().unwrap());
    // A visible own status acts as a barrier behind both blocked tickets.
    let own = send("/api/v1/statuses", 1, "status=own&visibility=public", "own");
    router
        .route(change(
            own["id"].as_str().unwrap().parse().unwrap(),
            "create",
        ))
        .await;
    let received = timeout(LIMIT, blocked.recv()).await.unwrap().unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&received.payload).unwrap()["id"],
        own["id"]
    );
    sqlx::query("DELETE FROM fedis.local_blocks")
        .execute(&mut admin)
        .await
        .unwrap();
    mutate("DELETE", &first.to_string(), 2, "", &[200]);
    router.route(change(first, "delete")).await;
    let deleted = timeout(LIMIT, healthy.recv()).await.unwrap().unwrap();
    assert_eq!(
        (deleted.event, deleted.payload),
        ("delete", first.to_string())
    );
    // Alice may read the post again. Her connection has never carried it.
    let mut removed = std::collections::HashSet::new();
    for _ in 0..2 {
        let item = timeout(LIMIT, blocked.recv()).await.unwrap().unwrap();
        assert_eq!((item.event, item.payload), ("delete", first.to_string()));
        removed.insert(item.channel);
    }
    assert_eq!(removed, std::collections::HashSet::from([Home, List(list)]));
    let next = publish("next", "public");
    router.route(change(next, "create")).await;
    let mut channels = std::collections::HashSet::new();
    for _ in 0..2 {
        let item = timeout(LIMIT, blocked.recv()).await.unwrap().unwrap();
        assert_eq!(item.event, "update");
        channels.insert(item.channel);
    }
    assert_eq!(
        channels,
        std::collections::HashSet::from([Home, List(list)])
    );
    router.revoke_grant(digest(3));
    assert!(timeout(LIMIT, blocked.recv()).await.unwrap().is_none());
    timeout(LIMIT, stalled).await.unwrap().unwrap();
    let member = sqlx::query_scalar("SELECT id FROM fedis.account_memberships WHERE account_id=$1")
        .bind(bob)
        .fetch_one(&mut admin)
        .await
        .unwrap();
    assert_eq!(
        timeout(LIMIT, healthy.recv()).await.unwrap().unwrap().event,
        "update"
    );
    router.revoke_membership(member);
    assert!(timeout(LIMIT, healthy.recv()).await.unwrap().is_none());

    let (id, overflow) = router.connect(digest(6)).await.unwrap();
    router.subscribe(id, Home).await.unwrap();
    for _ in 0..33 {
        router.route(change(next, "create")).await;
    }
    assert!(
        timeout(LIMIT, collect(overflow).recv())
            .await
            .unwrap()
            .is_none()
    );

    let (id, resync) = router.connect(digest(6)).await.unwrap();
    router.subscribe(id, Home).await.unwrap();
    router.route(change(next, "create")).await;
    router.route(Update::ReconnectAndResync).await;
    assert!(
        timeout(LIMIT, collect(resync).recv())
            .await
            .unwrap()
            .is_none()
    );
}

mod event_stream {
    use super::*;
    use std::io::{BufRead, BufReader};
    pub(super) fn line(stream: &mut BufReader<TcpStream>) -> String {
        let mut line = String::new();
        assert_ne!(stream.read_line(&mut line).unwrap(), 0);
        line.strip_suffix('\n')
            .unwrap()
            .trim_end_matches('\r')
            .to_owned()
    }
    pub(super) fn open(path: &str, key: u8) -> BufReader<TcpStream> {
        // HTTP/1.0 uses EOF framing. Split even short SSE fields across reads.
        let mut socket = TcpStream::connect(HTTP).unwrap();
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        write!(socket,"GET /api/v1/streaming/{path} HTTP/1.0\r\nHost: one.test\r\nAuthorization: Bearer {key:064x}\r\n\r\n").unwrap();
        let mut stream = BufReader::with_capacity(3, socket);
        assert!(line(&mut stream).contains(" 200 "));
        let mut content = false;
        loop {
            let header = line(&mut stream);
            if header.is_empty() {
                break;
            }
            content |= header.eq_ignore_ascii_case("content-type: text/event-stream");
        }
        assert!(content);
        stream
    }
    pub(super) fn event(stream: &mut BufReader<TcpStream>, expected: &str, data: &str) {
        assert_eq!(line(stream), format!("event: {expected}"));
        assert_eq!(line(stream), format!("data: {data}"));
        assert_eq!(line(stream), "");
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn websocket_and_sse_subscriptions() {
    use event_stream::{event, line, open};
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use status_http::{mutate, read, send};
    use std::io::BufRead;
    use tokio_tungstenite::{
        connect_async,
        tungstenite::{Error, Message, client::IntoClientRequest},
    };
    let _port = HTTP_PORT.lock().await;
    let (_cluster, server, mut admin, [alice, bob, _]) = local_accounts().await;
    for (account, key, scope) in [
        (alice, 1, "write"),
        (bob, 2, "write"),
        (alice, 3, "read:statuses"),
        (bob, 4, "read"),
    ] {
        grant(&mut admin, account, key, scope).await;
    }
    send(&format!("/api/v1/accounts/{bob}/follow"), 1, "", "follow");
    let list = send("/api/v1/lists", 1, "title=Live", "list")["id"]
        .as_str()
        .unwrap()
        .to_owned();
    send(
        &format!("/api/v1/lists/{list}/accounts"),
        1,
        &format!("account_ids[]={bob}"),
        "add",
    );
    probe("/api/v2/instance", 200);
    probe(
        &format!("/api/v1/streaming/public?access_token={:064x}", 3),
        400,
    );
    probe(
        &format!("/api/v1/streaming/user?stream=user&access_token={:064x}", 3),
        400,
    );
    probe(
        &format!("/api/v1/streaming/list?list={list}&access_token={:064x}", 4),
        403,
    );
    let opened = std::time::Instant::now();
    let (mut quiet, _) = connect_async(format!(
        "ws://{HTTP}/api/v1/streaming?access_token={:064x}",
        3
    ))
    .await
    .unwrap();
    let mut home = open("user", 3);
    home.get_ref()
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    assert_eq!(line(&mut home), ": heartbeat");
    assert_eq!(line(&mut home), "");
    home.get_ref().set_read_timeout(Some(LIMIT)).unwrap();
    let mut listed = open(&format!("list?list={list}"), 3);
    let url = format!("ws://{HTTP}/api/v1/streaming");
    for (query, code) in [
        (format!("stream=user&access_token={:064x}", 1), 401),
        (
            format!("stream=list&list={list}&access_token={:064x}", 4),
            403,
        ),
        (format!("stream=public&access_token={:064x}", 3), 400),
    ] {
        let Err(Error::Http(response)) = connect_async(format!("{url}?{query}")).await else {
            panic!("expected rejection")
        };
        assert_eq!(response.status(), code);
        assert!(response.body().as_ref().is_none_or(Vec::is_empty));
    }
    let mut request = url.clone().into_client_request().unwrap();
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {:064x}", 4).parse().unwrap(),
    );
    let (mut foreign, _) = connect_async(request).await.unwrap();
    let subscribe = json!({"type":"subscribe","stream":"list","list":list});
    foreign
        .send(Message::Text(subscribe.to_string().into()))
        .await
        .unwrap();
    type Socket = tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >;
    async fn disconnected(socket: &mut Socket) {
        assert!(matches!(
            tokio::time::timeout(LIMIT, socket.next()).await.unwrap(),
            None | Some(Err(_)) | Some(Ok(Message::Close(_)))
        ));
    }
    disconnected(&mut foreign).await;
    let mut request = format!("{url}?stream=user").into_client_request().unwrap();
    let protocol = format!("{:064x}", 3);
    request
        .headers_mut()
        .insert("sec-websocket-protocol", protocol.parse().unwrap());
    let (mut socket, response) = connect_async(request).await.unwrap();
    assert_eq!(response.headers()["sec-websocket-protocol"], protocol);
    async fn command(socket: &mut Socket, command: &Value) {
        socket
            .send(Message::Text(command.to_string().into()))
            .await
            .unwrap();
        // A pong fences earlier commands without relying on a delay.
        socket
            .send(Message::Ping(Default::default()))
            .await
            .unwrap();
        assert_eq!(
            tokio::time::timeout(LIMIT, socket.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            Message::Pong(Default::default())
        );
    }
    async fn frame(socket: &mut Socket) -> Value {
        let message = tokio::time::timeout(LIMIT, socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let Message::Text(text) = message else {
            panic!("expected text")
        };
        serde_json::from_str(&text).unwrap()
    }
    command(&mut socket, &subscribe).await;
    command(&mut socket, &subscribe).await;
    let post = send(
        "/api/v1/statuses",
        2,
        "status=first&visibility=private",
        "first",
    );
    let id = post["id"].as_str().unwrap();
    let payload = read(id, 3, 200).to_string();
    event(&mut home, "update", &payload);
    event(&mut listed, "update", &payload);
    drop(home);
    let frames = [frame(&mut socket).await, frame(&mut socket).await];
    for stream in [json!(["user"]), json!(["list", list])] {
        assert!(frames.contains(&json!({"stream":stream,"event":"update","payload":payload})));
    }
    command(&mut socket, &json!({"type":"unsubscribe","stream":"user"})).await;
    mutate("PUT", id, 2, "status=second", &[200]);
    event(&mut listed, "status.update", &read(id, 3, 200).to_string());
    assert_eq!(
        frame(&mut socket).await,
        json!({"stream":["list",list],"event":"status.update","payload":read(id,3,200).to_string()})
    );
    mutate("DELETE", id, 2, "", &[200]);
    event(&mut listed, "delete", id);
    assert_eq!(
        frame(&mut socket).await,
        json!({"stream":["list",list],"event":"delete","payload":id})
    );
    // Without a subscription only pings reach this socket.
    let ping = tokio::time::timeout(Duration::from_secs(35), quiet.next()).await;
    assert!(matches!(ping, Ok(Some(Ok(Message::Ping(_))))), "{ping:?}");
    assert!(opened.elapsed() >= Duration::from_secs(29));
    sqlx::query("DELETE FROM fedis.user_tokens WHERE token_digest=$1")
        .bind(Sha256::digest(protocol).as_slice())
        .execute(&mut admin)
        .await
        .unwrap();
    disconnected(&mut socket).await;
    assert!(listed.fill_buf().unwrap().is_empty());
    grant(&mut admin, alice, 3, "read").await;
    let mut idle = open("user", 3);
    let start = server.terminate();
    assert!(idle.fill_buf().unwrap().is_empty());
    server.assert_drained(start, &mut admin).await;
}

#[path = "serve/accounts.rs"]
mod accounts;
#[path = "serve/appeals.rs"]
mod appeals;
#[path = "serve/cases.rs"]
mod cases;
#[path = "serve/deletions.rs"]
mod deletions;
#[path = "serve/domains.rs"]
mod domains;
#[path = "serve/edits.rs"]
mod edits;
#[path = "serve/finding.rs"]
mod finding;
#[path = "serve/inbox.rs"]
mod inbox;
#[path = "serve/lists.rs"]
mod lists;
#[path = "serve/mutes.rs"]
mod mutes;
#[path = "serve/relationships.rs"]
mod relationships;
#[path = "serve/removals.rs"]
mod removals;
#[path = "serve/requests.rs"]
mod requests;
#[path = "serve/staff_alerts.rs"]
mod staff_alerts;

#[cfg(all(target_os = "linux", not(debug_assertions)))]
#[path = "serve/feed_load.rs"]
mod feed_load;

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn reply_context() {
    use status_http::{mutate, read, send};
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, carol]) = local_accounts().await;
    defer_home(&mut admin).await;
    for (account, key, scope) in [
        (alice, 1, "write"),
        (bob, 2, "write"),
        (carol, 3, "write"),
        (alice, 4, "read"),
        (bob, 5, "read"),
    ] {
        grant(&mut admin, account, key, scope).await;
    }
    sqlx::query(
        "UPDATE fedis.user_tokens SET scopes=ARRAY['read','write'] WHERE scopes=ARRAY['write']",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    send(&format!("/api/v1/accounts/{bob}/follow"), 1, "", "follow");
    let list = send("/api/v1/lists", 1, "title=Peers", "list");
    let id = list["id"].as_str().unwrap();
    send(
        &format!("/api/v1/lists/{id}/accounts"),
        1,
        &format!("account_ids[]={bob}"),
        "add",
    );
    let path = format!("/api/v1/timelines/list/{id}");
    let publish = |key, text: &str, options: &str| {
        send(
            "/api/v1/statuses",
            key,
            &format!("status={text}&visibility={options}"),
            text,
        )["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let root = publish(3, "root", "public");
    let child = publish(2, "child", &format!("public&in_reply_to_id={root}"));
    let leaf = publish(2, "leaf", &format!("public&in_reply_to_id={child}"));
    let secret = publish(
        2,
        "secret",
        &format!("direct&recipient_ids[]={alice}&in_reply_to_id={child}"),
    );
    let visible = publish(2, "visible", &format!("public&in_reply_to_id={secret}"));
    let context = |id: &str, key| read(&format!("{id}/context"), key, 200);
    assert_eq!(context(&leaf, 0)["ancestors"][0]["id"], root);
    assert_eq!(
        context(&child, 0)["descendants"].as_array().unwrap().len(),
        1
    );
    assert_eq!(context(&visible, 0)["ancestors"], serde_json::json!([]));
    assert_eq!(context(&visible, 4)["ancestors"][2]["id"], secret);
    assert!(read(&visible, 0, 200)["in_reply_to_id"].is_null());
    read(&format!("{secret}/context"), 0, 404);
    assert!(
        post_with_headers(
            "/api/v1/statuses",
            "application/json",
            &format!(r#"{{"status":"bad","visibility":"public","in_reply_to_id":"{secret}"}}"#),
            &format!("Authorization: Bearer {:064x}\r\n", 3)
        )
        .starts_with("HTTP/1.1 422 ")
    );
    let page = feed(&path, 4, 200).1;
    assert!(page.as_array().unwrap().iter().any(|s| s["id"] == leaf));
    assert!(!page.as_array().unwrap().iter().any(|s| s["id"] == child));
    assert_eq!(
        home("?exclude_replies=true", 4, 200).1,
        serde_json::json!([])
    );
    assert!(
        !home("", 4, 200)
            .1
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == child)
    );
    send(
        &format!("/api/v1/accounts/{carol}/follow"),
        1,
        "",
        "follow2",
    );
    assert!(
        home("", 4, 200)
            .1
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == child)
    );
    for policy in ["none", "followed"] {
        let list = send(
            "/api/v1/lists",
            1,
            &format!("title={policy}&replies_policy={policy}"),
            policy,
        );
        let id = list["id"].as_str().unwrap();
        send(
            &format!("/api/v1/lists/{id}/accounts"),
            1,
            &format!("account_ids[]={bob}"),
            "add",
        );
        let page = feed(&format!("/api/v1/timelines/list/{id}"), 4, 200).1;
        if policy == "none" {
            assert_eq!(page, serde_json::json!([]));
        } else {
            assert!(page.as_array().unwrap().iter().any(|s| s["id"] == child));
        }
    }
    let mut last = leaf.clone();
    for depth in 1..=17 {
        last = publish(
            2,
            &format!("reply{depth}"),
            &format!("public&in_reply_to_id={last}"),
        );
    }
    assert_eq!(context(&last, 0)["ancestors"].as_array().unwrap().len(), 16);
    assert_eq!(
        context(&leaf, 0)["descendants"].as_array().unwrap().len(),
        16
    );
    let uri = read(&leaf, 0, 200)["uri"].as_str().unwrap().to_owned();
    sqlx::query("UPDATE fedis.posts SET reply_to_uri=$1 WHERE id=$2::text::bigint")
        .bind(&uri)
        .bind(&root)
        .execute(&mut admin)
        .await
        .unwrap();
    assert_eq!(context(&root, 0)["ancestors"].as_array().unwrap().len(), 2);
    mutate("DELETE", &child, 2, "", &[200]);
    assert!(read(&leaf, 0, 200)["in_reply_to_id"].is_null());
    assert_eq!(context(&leaf, 0)["ancestors"], serde_json::json!([]));
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn saved_statuses() {
    use status_http::{mutate, read, send};
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, carol]) = local_accounts().await;
    defer_home(&mut admin).await;
    for (account, key, scope) in [
        (alice, 1, "write"),
        (bob, 2, "write"),
        (carol, 3, "write"),
        (alice, 4, "read"),
        (bob, 5, "read:statuses"),
    ] {
        grant(&mut admin, account, key, scope).await;
    }
    sqlx::query(
        "UPDATE fedis.user_tokens SET scopes=ARRAY['read','write'] WHERE scopes=ARRAY['write']",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    let publish = |text: &str| {
        send(
            "/api/v1/statuses",
            3,
            &format!("status={text}&visibility=public"),
            text,
        )["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let first = publish("first");
    let second = publish("second");
    let action =
        |id: &str, op: &str, key, code| mutate("POST", &format!("{id}/{op}"), key, "", &[code]);
    action(&first, "favourite", 4, 403);
    feed("/api/v1/bookmarks", 5, 403);
    for op in ["favourite", "bookmark"] {
        action(&second, op, 1, 200);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| action(&first, op, 1, 200));
            }
        });
        let path = format!("/api/v1/{op}s");
        let (headers, page) = feed(&format!("{path}?limit=1"), 1, 200);
        assert_eq!(page[0]["id"], first);
        let id = headers
            .split_once("max_id=")
            .unwrap()
            .1
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .unwrap();
        assert_ne!(id, first);
        assert_eq!(
            feed(&format!("{path}?max_id={id}"), 1, 200).1,
            serde_json::json!([read(&second, 1, 200)])
        );
        assert_eq!(feed(&path, 2, 200).1, serde_json::json!([]));
        assert_eq!(feed(&path, 1, 200).1.as_array().unwrap().len(), 2);
    }
    assert_eq!(read(&first, 1, 200)["bookmarked"], true);
    assert_eq!(read(&first, 2, 200)["bookmarked"], false);
    assert_eq!(read(&first, 0, 200)["favourites_count"], 1);
    assert!(read(&first, 0, 200).get("bookmarked").is_none());
    assert_eq!(action(&first, "favourite", 2, 200)["favourites_count"], 2);
    for _ in 0..2 {
        let status = action(&first, "unfavourite", 1, 200);
        assert_eq!(status["favourites_count"], 1);
        assert_eq!(status["favourited"], false);
        assert_eq!(status["bookmarked"], true);
    }
    assert_eq!(read(&first, 2, 200)["favourited"], true);
    assert_eq!(action(&second, "unbookmark", 1, 200)["bookmarked"], false);
    mutate("PUT", &first, 3, "status=edited", &[200]);
    assert_eq!(read(&first, 1, 200)["favourites_count"], 1);
    assert_eq!(
        read(&format!("{first}/history"), 1, 200)
            .as_array()
            .unwrap()
            .len(),
        2
    );
    sqlx::query("INSERT INTO fedis.membership_permissions SELECT id,'manage_interactions',false FROM fedis.account_memberships WHERE account_id=$1").bind(bob).execute(&mut admin).await.unwrap();
    action(&first, "unfavourite", 2, 401);
    grant(&mut admin, bob, 6, "write").await;
    sqlx::query(
        "UPDATE fedis.user_tokens SET scopes=ARRAY['read','write'] WHERE scopes=ARRAY['write']",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    action(&first, "unfavourite", 6, 403);
    assert!(read(&first, 6, 200).get("favourited").is_none());
    assert_eq!(feed("/api/v1/favourites", 6, 200).1, serde_json::json!([]));
    send(&format!("/api/v1/accounts/{alice}/block"), 3, "", "block");
    action(&first, "favourite", 1, 404);
    for path in ["/api/v1/favourites", "/api/v1/bookmarks"] {
        assert_eq!(feed(path, 1, 200).1, serde_json::json!([]));
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn boost_statuses() {
    use sha2::{Digest, Sha256};
    use status_http::{mutate, read, send};
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, carol]) = local_accounts().await;
    defer_home(&mut admin).await;
    for (account, key) in [(alice, 1), (bob, 2), (carol, 3)] {
        grant(&mut admin, account, key, "write").await;
    }
    sqlx::query(
        "UPDATE fedis.user_tokens SET scopes=ARRAY['read','write'] WHERE scopes=ARRAY['write']",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    let publish = |visibility: &str| {
        send(
            "/api/v1/statuses",
            3,
            &format!("status=original&visibility={visibility}"),
            visibility,
        )["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let action =
        |id: &str, op: &str, key, code| mutate("POST", &format!("{id}/{op}"), key, "", &[code]);
    action(&publish("private"), "reblog", 3, 404);
    let unlisted = publish("unlisted");
    assert_eq!(
        action(&unlisted, "reblog", 2, 200)["visibility"],
        "unlisted"
    );
    mutate(
        "POST",
        &format!("{unlisted}/reblog"),
        1,
        "visibility=private",
        &[422],
    );
    let id = publish("public");
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| action(&id, "reblog", 1, 200));
        }
    });
    let first = action(&id, "reblog", 1, 200);
    let a = first["id"].as_str().unwrap();
    assert_ne!(a, id);
    assert_eq!(first["content"], "");
    assert_eq!(first["reblog"], read(&id, 1, 200));
    assert_eq!(first["reblog"]["reblogged"], true);
    assert_eq!(first["reblog"]["reblogs_count"], 1);
    mutate("PUT", a, 1, "status=edited", &[404]);
    mutate("DELETE", a, 1, "", &[404]);
    let second = action(a, "reblog", 2, 200);
    let b = second["id"].as_str().unwrap();
    assert_eq!(second["reblog"]["id"], id);
    assert_eq!(second["reblog"]["reblogs_count"], 2);
    let public = "/api/v1/timelines/public";
    let page = feed(public, 0, 200).1;
    assert_eq!(page.as_array().unwrap().len(), 2);
    assert_eq!(page[0]["id"], b);
    let (headers, filtered) = feed(&format!("{public}?exclude_reblogs=1&limit=1"), 0, 200);
    assert!(headers.contains("exclude_reblogs=true"));
    assert_eq!(filtered[0]["id"], id);
    feed(&format!("{public}?exclude_reblogs=yes"), 0, 400);
    assert_eq!(
        feed("/api/v1/timelines/home?exclude_reblogs=true", 1, 200).1,
        serde_json::json!([])
    );
    assert_eq!(action(a, "unreblog", 1, 200)["reblogged"], false);
    read(a, 0, 404);
    assert_eq!(action(&id, "unreblog", 1, 200)["reblogs_count"], 1);
    let again = action(b, "reblog", 1, 200);
    let c = again["id"].as_str().unwrap();
    assert_ne!(c, a);
    mutate("PUT", &id, 3, "status=updated", &[200]);
    assert_eq!(read(c, 0, 200)["reblog"]["content"], "<p>updated</p>");
    let live = async |db: &mut sqlx::PgConnection| {
        sqlx::query_scalar::<_, Option<String>>("SELECT payload FROM fedis.live_view($1,NULL,$2,1)")
            .bind(Sha256::digest(format!("{:064x}", 1)).as_slice())
            .bind(c.parse::<i64>().unwrap())
            .fetch_one(db)
            .await
            .unwrap()
    };
    assert!(live(&mut admin).await.unwrap().contains("updated"));
    send(&format!("/api/v1/accounts/{alice}/block"), 3, "", "block");
    read(c, 1, 404);
    read(b, 1, 404);
    read(c, 3, 404);
    read(c, 2, 200);
    assert!(live(&mut admin).await.is_none());
    mutate("DELETE", &id, 3, "", &[200]);
    for wrapper in [b, c] {
        read(wrapper, 0, 404);
        read(&format!("{wrapper}/history"), 2, 404);
    }
    assert_eq!(feed(public, 0, 200).1, serde_json::json!([]));
    support::check_counts(&mut admin).await;
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn author_counts() -> Result<(), sqlx::Error> {
    use sha2::{Digest, Sha256};
    use sqlx::Connection;
    use status_http::{mutate, send};
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut admin, [alice, bob, carol]) = local_accounts().await;
    defer_home(&mut admin).await;
    for (account, key) in [(alice, 1), (bob, 2), (carol, 3)] {
        grant(&mut admin, account, key, "write").await;
    }
    sqlx::query("UPDATE fedis.user_tokens SET scopes=ARRAY['read','write']")
        .execute(&mut admin)
        .await?;
    // Followers, follows and posts, as an account shows them.
    let shown = |account: &serde_json::Value| {
        ["followers_count", "following_count", "statuses_count"]
            .map(|name| account[name].as_i64().unwrap())
    };
    let counts = |id: i64, key: u8| shown(&feed(&format!("/api/v1/accounts/{id}"), key, 200).1);
    let publish = |key: u8, text: &str, more: &str| {
        send(
            "/api/v1/statuses",
            key,
            &format!("status={text}&visibility=public{more}"),
            text,
        )
    };
    let id = |status: &serde_json::Value| status["id"].as_str().unwrap().to_owned();
    let act = |path: String, key: u8| send(&path, key, "", "");

    // The answer to a publication or a boost already includes it.
    assert_eq!(counts(bob, 0), [0, 0, 0]);
    let first = publish(2, "first", "");
    assert_eq!(shown(&first["account"]), [0, 0, 1]);
    for hidden in ["unlisted", "private"] {
        let post = send(
            "/api/v1/statuses",
            2,
            &format!("status=x&visibility={hidden}"),
            hidden,
        );
        assert_eq!(shown(&post["account"]), [0, 0, 1]);
    }
    let original = publish(1, "original", "");
    let boost = act(format!("/api/v1/statuses/{}/reblog", id(&original)), 2);
    assert_eq!(shown(&boost["account"]), [0, 0, 2]);
    assert_eq!(shown(&boost["reblog"]["account"]), [0, 0, 1]);
    mutate("PUT", &id(&first), 2, "status=edited", &[200]);
    assert_eq!(counts(bob, 1), [0, 0, 2]);
    act(format!("/api/v1/statuses/{}/unreblog", id(&original)), 2);
    assert_eq!(counts(bob, 1), [0, 0, 1]);
    act(format!("/api/v1/statuses/{}/reblog", id(&original)), 2);
    mutate("DELETE", &id(&first), 2, "", &[200]);
    assert_eq!(counts(bob, 0), [0, 0, 1]);

    // Alice approves her followers.
    let relate =
        |peer: i64, action: &str, key| act(format!("/api/v1/accounts/{peer}/{action}"), key);
    let decide =
        |peer: i64, action: &str| act(format!("/api/v1/follow_requests/{peer}/{action}"), 1);
    let both = || (counts(alice, 0), counts(bob, 0));
    relate(alice, "follow", 2);
    assert_eq!(both(), ([0, 0, 1], [0, 0, 1]));
    decide(bob, "authorize");
    assert_eq!(both(), ([1, 0, 1], [0, 1, 1]));
    relate(bob, "follow", 1);
    relate(bob, "follow", 1);
    relate(bob, "follow", 3);
    assert_eq!(both(), ([1, 1, 1], [2, 1, 1]));
    relate(alice, "unfollow", 2);
    assert_eq!(both(), ([0, 1, 1], [2, 0, 1]));
    relate(alice, "follow", 2);
    decide(bob, "reject?request_id=2");
    assert_eq!(both(), ([0, 1, 1], [2, 0, 1]));
    relate(alice, "follow", 2);
    decide(bob, "authorize?request_id=3");
    assert_eq!(both(), ([1, 1, 1], [2, 1, 1]));
    relate(bob, "block", 1);
    assert_eq!(both(), ([0, 0, 1], [1, 0, 1]));
    support::check_counts(&mut admin).await;

    // A suspended follower still counts and returns with the same totals.
    let suspend = "UPDATE fedis.accounts SET suspended=$2 WHERE id=$1";
    for hidden in [true, false] {
        sqlx::query(suspend)
            .bind(carol)
            .bind(hidden)
            .execute(&mut admin)
            .await?;
        assert_eq!(counts(bob, 0), [1, 0, 1]);
        let path = format!("/api/v1/accounts/{carol}");
        feed(&path, 0, if hidden { 404 } else { 200 });
    }
    assert_eq!(counts(carol, 0), [0, 1, 0]);

    // Two people publish for one profile while others follow and leave it.
    std::thread::scope(|s| {
        for writer in 0..2 {
            s.spawn(move || {
                for n in 0..5 {
                    publish(2, &format!("both{writer}{n}"), "");
                }
            });
        }
        s.spawn(|| {
            for _ in 0..5 {
                relate(bob, "unfollow", 3);
                relate(bob, "follow", 3);
            }
        });
        s.spawn(|| {
            for _ in 0..5 {
                relate(carol, "follow", 2);
                relate(carol, "unfollow", 2);
            }
        });
    });
    assert_eq!(counts(bob, 0), [1, 0, 11]);
    support::check_counts(&mut admin).await;

    // Bob answers a post while he deletes it. The answer waits for the post
    // and must not hold his totals meanwhile.
    let parent = id(&publish(2, "parent", ""));
    let mut other = connect(&cluster.primary()).await.unwrap();
    let mut deletion = other.begin().await?;
    sqlx::query("SELECT FROM fedis.posts WHERE id=$1::text::bigint FOR UPDATE")
        .bind(&parent)
        .execute(&mut *deletion)
        .await?;
    let body = format!("status=answer&visibility=public&in_reply_to_id={parent}");
    let answer = tokio::task::spawn_blocking(move || {
        post_with_headers(
            "/api/v1/statuses",
            "application/x-www-form-urlencoded",
            &body,
            &format!("Authorization: Bearer {:064x}\r\n", 2),
        )
    });
    let deadline = Instant::now() + LIMIT;
    while !sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT FROM pg_stat_activity
            WHERE usename='fedis_runtime' AND wait_event_type='Lock')",
    )
    .fetch_one(&mut admin)
    .await?
    {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    sqlx::query("SELECT fedis.delete_status($1::text::bigint,$2)")
        .bind(&parent)
        .bind(Sha256::digest(format!("{:064x}", 2)).as_slice())
        .execute(&mut *deletion)
        .await?;
    deletion.commit().await?;
    let answer = answer.await.unwrap();
    assert!(!answer.starts_with("HTTP/1.1 5"), "{answer}");
    support::check_counts(&mut admin).await;

    // One card for each author, however many posts, boosts and quotes show it.
    let quoting = publish(1, "quoting", "");
    sqlx::query(
        "INSERT INTO fedis.post_quotes(post_id,target_uri,target_id,authorization_uri,state)
        SELECT $1::text::bigint,object_uri,id,object_uri||'/quotes/1','accepted'
        FROM fedis.posts WHERE id=$2::text::bigint",
    )
    .bind(id(&quoting))
    .bind(id(&original))
    .execute(&mut admin)
    .await?;
    let mut tx = admin.begin().await?;
    sqlx::query("SET LOCAL track_functions='all'")
        .execute(&mut *tx)
        .await?;
    let page: Vec<String> = sqlx::query_scalar(
        "SELECT payload FROM fedis.status_batch(ARRAY(SELECT id FROM fedis.posts),NULL)",
    )
    .fetch_all(&mut *tx)
    .await?;
    let accounts: usize = page
        .iter()
        .map(|p| p.matches("\"statuses_count\"").count())
        .sum();
    assert!(accounts > 14, "{accounts}");
    let built: i64 = sqlx::query_scalar(
        "SELECT calls FROM pg_stat_xact_user_functions WHERE funcname='status_profile'",
    )
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(built, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn boost_delivery() {
    use fedis::live::{Change, Channel, Router, Update};
    use sha2::{Digest, Sha256};
    use sqlx::Connection;
    use status_http::{mutate, send};
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut admin, [alice, bob, carol]) = local_accounts().await;
    defer_home(&mut admin).await;
    for (account, key) in [(alice, 1), (bob, 2), (carol, 3)] {
        grant(&mut admin, account, key, "write").await;
    }
    grant(&mut admin, alice, 4, "read").await;
    send(&format!("/api/v1/accounts/{bob}/follow"), 1, "", "follow");
    sqlx::query(
        "UPDATE fedis.user_tokens SET scopes=ARRAY['read','write'] WHERE scopes=ARRAY['write']",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    let original = send(
        "/api/v1/statuses",
        3,
        "status=original&visibility=public",
        "original",
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let wrapper = mutate("POST", &format!("{original}/reblog"), 2, "", &[200])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let post = wrapper.parse::<i64>().unwrap();
    let mut tx = admin.begin().await.unwrap();
    sqlx::query("UPDATE fedis.jobs j SET run_at=now() FROM fedis.post_events e WHERE j.kind='home' AND j.work_id=e.id AND e.post_id=$1")
        .bind(post).execute(&mut *tx).await.unwrap();
    sqlx::query("SELECT fedis.prepare_home(job_id,generation) FROM fedis.claim_jobs('home',1)")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM fedis.home_entries WHERE account_id=$1 AND post_id=$2)"
        )
        .bind(alice)
        .bind(post)
        .fetch_one(&mut *tx)
        .await
        .unwrap()
    );
    tx.rollback().await.unwrap();
    let pool = sqlx::PgPool::connect_with(cluster.primary().username("fedis_runtime"))
        .await
        .unwrap();
    let router = Router::new(pool, "one.test".into());
    let (id, writer) = router
        .connect(Sha256::digest(format!("{:064x}", 4)).into())
        .await
        .unwrap();
    router.subscribe(id, Channel::Home).await.unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(2);
    tokio::spawn(writer.run(async move |d| tx.send(d).await.map_err(|_| ())));
    let change = |post_id, version, event: &str| {
        Update::Batch(vec![Change {
            target: post_id,
            recipient_id: None,
            staff_member_id: None,
            version,
            event: event.into(),
        }])
    };
    router.route(change(post, 1, "create")).await;
    let update = tokio::time::timeout(LIMIT, rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&update.payload).unwrap()["id"],
        wrapper
    );
    mutate("DELETE", &original, 3, "", &[200]);
    router
        .route(change(original.parse().unwrap(), 2, "delete"))
        .await;
    let delete = tokio::time::timeout(LIMIT, rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(delete.event, "delete");
    assert_eq!(delete.payload, wrapper);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn local_quotes() {
    use sha2::{Digest, Sha256};
    use status_http::{mutate, read, send};
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, carol]) = local_accounts().await;
    defer_home(&mut admin).await;
    for (account, key) in [(alice, 1), (bob, 2), (carol, 3)] {
        grant(&mut admin, account, key, "write").await;
    }
    sqlx::query(
        "UPDATE fedis.user_tokens SET scopes=ARRAY['read','write'] WHERE scopes=ARRAY['write']",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    let publish = |key, body: &str, retry: &str| {
        send(
            "/api/v1/statuses",
            key,
            &format!("visibility=public&{body}"),
            retry,
        )["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let target = publish(3, "status=original", "target");
    let quote = |retry: &str| {
        publish(
            2,
            &format!("status=comment&quoted_status_id={target}"),
            retry,
        )
    };
    let decide = |id: &str, action: &str, key, code| {
        mutate("POST", &format!("{id}/quote/{action}"), key, "", &[code])
    };
    let denied = quote("deny");
    // Only the author learns what a pending quote is about.
    let request = read(&denied, 3, 200)["quote"].take();
    assert_eq!(request["quoted_status"]["id"], target);
    assert_eq!(request["decisions"], serde_json::json!(["approve", "deny"]));
    for key in [0, 1, 2] {
        assert_eq!(
            read(&denied, key, 200)["quote"],
            serde_json::json!({"state":"pending","quoted_status":null})
        );
    }
    decide(&denied, "approve", 2, 404);
    decide(&denied, "deny", 3, 200);
    decide(&denied, "approve", 3, 404);
    assert_eq!(read(&denied, 0, 200)["quote"]["state"], "rejected");
    let id = quote("approve");
    assert_eq!(id, quote("approve"));
    mutate("PUT", &id, 2, "status=edited", &[200]);
    let history = format!("{id}/history");
    assert!(!read(&history, 1, 200).to_string().contains(&target));
    decide(&id, "approve", 3, 200);
    assert!(
        !read(&format!("{history}?exclude_quotes=1"), 1, 200)
            .to_string()
            .contains(&target)
    );
    let revisions = read(&history, 1, 200);
    assert_eq!(revisions[0]["content"], "<p>comment</p>");
    assert_eq!(revisions[1]["content"], "<p>edited</p>");
    for version in revisions.as_array().unwrap() {
        assert_eq!(version["quote"]["quoted_status"]["id"], target);
    }
    let home = "/api/v1/timelines/home";
    assert_eq!(feed(home, 2, 200).1[0]["id"], id);
    assert_eq!(
        feed(&format!("{home}?exclude_quotes=true"), 2, 200).1,
        serde_json::json!([])
    );
    feed(&format!("{home}?exclude_quotes=yes"), 2, 400);
    let boost = mutate("POST", &format!("{id}/reblog"), 1, "", &[200]);
    let wrapper = boost["id"].as_str().unwrap();
    let live = async |db: &mut sqlx::PgConnection| {
        sqlx::query_scalar::<_, String>("SELECT payload FROM fedis.live_view($1,NULL,$2,1)")
            .bind(Sha256::digest(format!("{:064x}", 1)).as_slice())
            .bind(wrapper.parse::<i64>().unwrap())
            .fetch_one(db)
            .await
            .unwrap()
    };
    assert!(live(&mut admin).await.contains("original"));
    send(&format!("/api/v1/accounts/{alice}/block"), 3, "", "block");
    for payload in [
        read(&id, 1, 200).to_string(),
        read(&history, 1, 200).to_string(),
        read(wrapper, 1, 200).to_string(),
        live(&mut admin).await,
    ] {
        assert!(
            payload.contains("edited")
                && !payload.contains("original")
                && !payload.contains(&target)
        );
    }
    assert_eq!(read(&id, 2, 200)["quote"]["state"], "accepted");
    decide(&id, "revoke", 3, 200);
    decide(&id, "approve", 3, 404);
    assert_eq!(
        read(&id, 2, 200)["quote"],
        serde_json::json!({"state":"revoked","quoted_status":null})
    );
    assert!(!read(&history, 2, 200).to_string().contains(&target));

    let closed = publish(3, "status=closed&quote_policy=nobody", "closed");
    let automatic = publish(3, "status=open&quote_policy=public", "open");
    for (key, forbidden) in [(2, &closed), (1, &automatic)] {
        let response=post_with_headers("/api/v1/statuses","application/json",
            &serde_json::json!({"status":"test","visibility":"public","quoted_status_id":forbidden}).to_string(),
            &format!("Authorization: Bearer {key:064x}\r\n"));
        assert!(response.starts_with("HTTP/1.1 422 "), "{response}");
    }
    let accepted = publish(
        2,
        &format!("status=test&quoted_status_id={automatic}"),
        "auto",
    );
    assert_eq!(
        read(&accepted, 0, 200)["quote"]["quoted_status"]["id"],
        automatic
    );
    mutate("DELETE", &automatic, 3, "", &[200]);
    assert_eq!(read(&accepted, 0, 200)["quote"]["state"], "unauthorized");
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn quote_requests() -> Result<(), sqlx::Error> {
    use serde_json::json;
    use status_http::{mutate, read, send};
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol]) = local_accounts().await;
    for (account, key) in [(alice, 1), (bob, 2), (carol, 3)] {
        grant(&mut db, account, key, "write").await;
    }
    sqlx::query("UPDATE fedis.user_tokens SET scopes=ARRAY['read','write']")
        .execute(&mut db)
        .await?;
    // The test publishes more than a person may in a minute.
    sqlx::raw_sql(
        "CREATE FUNCTION public.forget() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN NEW.hits := 1; RETURN NEW; END';
         CREATE TRIGGER forget BEFORE INSERT OR UPDATE ON fedis.abuse_counts FOR EACH ROW EXECUTE FUNCTION public.forget()",
    )
    .execute(&mut db)
    .await?;
    // Key 4 is Bob as an editor of Alice's profile.
    grant_editor(&mut db, alice, bob).await?;
    sqlx::query("INSERT INTO fedis.local_follows(follower,followed,active) VALUES($1,$2,true)")
        .bind(bob)
        .bind(alice)
        .execute(&mut db)
        .await?;
    let mut n = 0;
    let mut publish = |key: u8, body: &str| {
        n += 1;
        let post = send("/api/v1/statuses", key, body, &format!("post{n}"));
        post["id"].as_str().unwrap().to_owned()
    };
    let refuse = |key: u8, target: &str| {
        let response = post_with_headers(
            "/api/v1/statuses",
            "application/x-www-form-urlencoded",
            &format!("status=no&visibility=public&quoted_status_id={target}"),
            &format!("Authorization: Bearer {key:064x}\r\n"),
        );
        assert!(response.starts_with("HTTP/1.1 422 "), "{response}");
    };
    // The same answers as the reference, for the author, a follower and a visitor.
    let closed = json!([[], []]);
    let mut posts = vec![];
    for (visibility, open) in [
        ("public", true),
        ("unlisted", true),
        ("private", false),
        ("direct", false),
    ] {
        for (policy, groups, answer) in [
            ("public", json!([["public"], []]), "automatic"),
            ("manual", json!([[], ["public"]]), "manual"),
            ("nobody", closed.clone(), "denied"),
        ] {
            let to = if open || visibility == "private" {
                String::new()
            } else {
                format!("&recipient_ids[]={bob}")
            };
            let id = publish(
                1,
                &format!("status=target&visibility={visibility}&quote_policy={policy}{to}"),
            );
            let author = if visibility == "direct" {
                "denied"
            } else {
                "automatic"
            };
            let readers = [
                (1, author),
                (2, if open { answer } else { "denied" }),
                (0, "denied"),
            ];
            for (key, expected) in &readers[..if open { 3 } else { 2 }] {
                let approval = read(&id, *key, 200)["quote_approval"].take();
                assert_eq!(
                    approval["current_user"], *expected,
                    "{visibility} {policy} {key}"
                );
                assert_eq!(
                    json!([approval["automatic"], approval["manual"]]),
                    if open { groups.clone() } else { closed.clone() }
                );
            }
            if !open || policy == "nobody" {
                refuse(2, &id);
            }
            if visibility == "direct" {
                refuse(1, &id);
            } else {
                // Authors need no approval for a quote of themselves.
                let own = publish(
                    1,
                    &format!("status=own&visibility={visibility}&quoted_status_id={id}"),
                );
                let quote = read(&own, 1, 200)["quote"].take();
                assert_eq!(
                    (&quote["state"], &quote["quoted_status"]["id"]),
                    (&json!("accepted"), &json!(id))
                );
                assert_eq!(quote["decisions"], json!(["revoke"]));
            }
            posts.push(id);
        }
    }
    let boost = mutate("POST", &format!("{}/reblog", posts[1]), 3, "", &[200]);
    for status in [&boost, &boost["reblog"]] {
        assert_eq!(status["quote_approval"]["manual"], json!(["public"]));
        assert_eq!(status["quote_approval"]["current_user"], "manual");
    }

    let target = &posts[1];
    let alerts = async |db: &mut sqlx::PgConnection, key: u8| {
        tokio::time::timeout(LIMIT, async {
            while sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT FROM fedis.jobs WHERE kind='quote')",
            )
            .fetch_one(&mut *db)
            .await
            .unwrap()
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        feed("/api/v1/notifications?types[]=quote", key, 200).1
    };
    assert_eq!(alerts(&mut db, 1).await, json!([]));
    let request = |publish: &mut dyn FnMut(u8, &str) -> String, rest: &str| {
        publish(
            3,
            &format!("status=comment&quoted_status_id={target}&{rest}"),
        )
    };
    // Alice cannot read this comment, so there is nothing to decide.
    let hidden = request(&mut publish, "visibility=private");
    assert_eq!(alerts(&mut db, 1).await, json!([]));
    mutate("POST", &format!("{hidden}/quote/approve"), 1, "", &[404]);

    let id = request(&mut publish, "visibility=public");
    let alert = alerts(&mut db, 1).await;
    assert_eq!(alert.as_array().unwrap().len(), 1);
    assert_eq!(alert[0]["account"]["acct"], "carol");
    assert_eq!(alert[0]["status"]["id"], id);
    let quote = &alert[0]["status"]["quote"];
    assert_eq!(
        (&quote["state"], &quote["quoted_status"]["id"]),
        (&json!("pending"), &json!(target))
    );
    assert_eq!(quote["decisions"], json!(["approve", "deny"]));
    let secret = json!({"state":"pending","quoted_status":null});
    for key in [0, 2, 3] {
        assert_eq!(read(&id, key, 200)["quote"], secret);
        assert_eq!(read(&format!("{id}/history"), key, 200)[0]["quote"], secret);
        // Not even next to the quoted post, which the same page contains.
        let page = feed("/api/v1/timelines/public", key, 200).1;
        let on_page = |id: &str| {
            let mut posts = page.as_array().unwrap().iter();
            posts.find(|post| post["id"] == id).unwrap()
        };
        assert_eq!(on_page(&id)["quote"], secret);
        assert!(on_page(target).get("quote").is_none());
    }
    // An editor may change public posts of the profile unless an owner forbids it.
    assert!(read(&id, 4, 200)["quote"]["decisions"].is_array());
    let forbid = "INSERT INTO fedis.membership_permissions
        SELECT id,'edit_public',false FROM fedis.account_memberships WHERE account_id=$1 AND role='editor'";
    sqlx::query("SET session_replication_role=replica")
        .execute(&mut db)
        .await?;
    sqlx::query(forbid).bind(alice).execute(&mut db).await?;
    sqlx::query("SET session_replication_role=origin")
        .execute(&mut db)
        .await?;
    assert_eq!(read(&id, 4, 200)["quote"], secret);
    assert_eq!(alerts(&mut db, 4).await[0]["status"]["quote"], secret);
    mutate("POST", &format!("{id}/quote/approve"), 4, "", &[404]);

    // The alert outlives an approval and goes with a refusal.
    mutate("POST", &format!("{id}/quote/approve"), 1, "", &[200]);
    let alert_id = alert[0]["id"].clone();
    let alert = alerts(&mut db, 1).await;
    assert_eq!(alert.as_array().unwrap().len(), 1);
    assert_eq!(alert[0]["id"], alert_id);
    assert_eq!(alert[0]["status"]["quote"]["decisions"], json!(["revoke"]));
    let shown = read(&id, 4, 200)["quote"].take();
    assert_eq!(shown["quoted_status"]["id"], *target);
    assert!(shown.get("decisions").is_none());
    mutate("POST", &format!("{id}/quote/revoke"), 4, "", &[404]);
    mutate("POST", &format!("{id}/quote/revoke"), 1, "", &[200]);
    let id = request(&mut publish, "visibility=public");
    assert_eq!(alerts(&mut db, 1).await[0]["status"]["id"], id);
    assert_eq!(
        mutate("POST", &format!("{id}/quote/deny"), 1, "", &[200]),
        json!({"state":"rejected"})
    );
    for key in [0, 1, 3] {
        assert_eq!(
            read(&id, key, 200)["quote"],
            json!({"state":"rejected","quoted_status":null})
        );
    }
    assert_eq!(alerts(&mut db, 1).await, json!([]));

    // A request ends with either post.
    let id = request(&mut publish, "visibility=public");
    assert_eq!(alerts(&mut db, 1).await.as_array().unwrap().len(), 1);
    // A block hides both posts, and nobody can ask or decide.
    send(&format!("/api/v1/accounts/{carol}/block"), 1, "", "block");
    read(target, 3, 404);
    refuse(3, target);
    read(&id, 1, 404);
    mutate("POST", &format!("{id}/quote/approve"), 1, "", &[404]);
    assert_eq!(alerts(&mut db, 1).await, json!([]));
    sqlx::query("DELETE FROM fedis.local_blocks")
        .execute(&mut db)
        .await?;
    mutate("DELETE", target, 1, "", &[200]);
    assert_eq!(read(&id, 1, 200)["quote"], secret);
    mutate("POST", &format!("{id}/quote/approve"), 1, "", &[404]);
    assert_eq!(alerts(&mut db, 1).await, json!([]));
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn federated_reactions() {
    use serde_json::{Value, json};
    use status_http::{read, send};
    const PEER: &str = "https://peer.test/users/sam";
    const LOCAL: &str = "https://one.test/users/alice";
    const PUBLIC: &str = "https://www.w3.org/ns/activitystreams#Public";
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, _]) = local_accounts().await;
    grant(&mut db, alice, 1, "write").await;
    grant(&mut db, bob, 2, "read").await;
    let peer: i64 = sqlx::query_scalar(
        "SELECT fedis.cache_actor($1,'sam','peer.test','key','pem',$1 || '/inbox',NULL)",
    )
    .bind(PEER)
    .fetch_one(&mut db)
    .await
    .unwrap();
    async fn receive(db: &mut sqlx::PgConnection, doc: &Value, target: &str) -> bool {
        sqlx::query_scalar(
            "WITH receipt AS (INSERT INTO fedis.inbox(sender,key_id,target,body)
             VALUES($1,'key',$2,$3) RETURNING id)
             SELECT fedis.record_reaction(id) FROM receipt",
        )
        .bind(PEER)
        .bind(format!("{target}/inbox"))
        .bind(doc.to_string().as_bytes())
        .fetch_one(db)
        .await
        .unwrap()
    }
    let post = send(
        "/api/v1/statuses",
        1,
        "status=text&visibility=public",
        "original",
    );
    let original = read(post["id"].as_str().unwrap(), 0, 200);
    let id = original["id"].as_str().unwrap();
    let secret = send(
        "/api/v1/statuses",
        1,
        "status=secret&visibility=private",
        "secret",
    );
    let secret_uri = format!("{LOCAL}/statuses/{}", secret["id"].as_str().unwrap());
    for (kind, count) in [("Like", "favourites_count"), ("Announce", "reblogs_count")] {
        let make = |n| json!({"id":format!("{PEER}#{kind}/{n}"),"actor":PEER,"type":kind,"object":original["uri"],"to":[PUBLIC]});
        let undo = |object: &Value, n| json!({"id":format!("{PEER}#{kind}/undo/{n}"),"actor":PEER,"type":"Undo","object":object});
        let mut hidden = make(0);
        hidden["object"] = json!(secret_uri);
        assert!(!receive(&mut db, &hidden, LOCAL).await);
        assert!(!receive(&mut db, &make(1), "https://one.test/users/bob").await);
        if kind == "Announce" {
            let mut private = make(0);
            private["to"] = json!([format!("{PEER}/followers")]);
            assert!(!receive(&mut db, &private, LOCAL).await);
        }
        let first = make(1);
        assert!(receive(&mut db, &first, LOCAL).await);
        assert!(!receive(&mut db, &first, LOCAL).await);
        let mut forged = undo(&first, 1);
        forged["object"]["object"] = json!(secret_uri);
        assert!(!receive(&mut db, &forged, LOCAL).await);
        forged = undo(&first, 1);
        forged["actor"] = json!("https://peer.test/users/other");
        assert!(!receive(&mut db, &forged, LOCAL).await);
        assert_eq!(read(id, 2, 200)[count], 1);
        let old = undo(&first, 1);
        assert!(receive(&mut db, &old, LOCAL).await);
        assert_eq!(read(id, 2, 200)[count], 0);
        assert!(receive(&mut db, &undo(&make(2), 2), LOCAL).await);
        assert!(!receive(&mut db, &make(2), LOCAL).await);
        assert!(receive(&mut db, &make(3), LOCAL).await);
        assert!(!receive(&mut db, &old, LOCAL).await);
        assert!(!receive(&mut db, &undo(&first["id"], 3), LOCAL).await);
        assert_eq!(read(id, 2, 200)[count], 1);
    }
    let wrapper: String = sqlx::query_scalar(
        "SELECT id::text FROM fedis.posts WHERE boost_of_id IS NOT NULL AND deleted_at IS NULL",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    let boost = read(&wrapper, 2, 200);
    assert_eq!(boost["reblog"]["id"], id);
    // The verified actor cannot turn an existing wrapper into a Note.
    let collision = json!({"actor":PEER, "type":"Create", "id":format!("{PEER}#create"),
        "object":{"attributedTo":PEER,"type":"Note","id":boost["uri"],"to":[PUBLIC],"content":"replacement"}});
    assert!(
        sqlx::query_scalar::<_, Option<i64>>(
            "WITH receipt AS (INSERT INTO fedis.inbox(sender,key_id,target,body)
         VALUES($1,'key','https://one.test/inbox',$2) RETURNING id)
         SELECT fedis.import_note(id) FROM receipt"
        )
        .bind(PEER)
        .bind(collision.to_string().as_bytes())
        .fetch_one(&mut db)
        .await
        .unwrap()
        .is_none()
    );
    for blocked in [peer, alice] {
        sqlx::query("INSERT INTO fedis.local_blocks VALUES($1,$2)")
            .bind(bob)
            .bind(blocked)
            .execute(&mut db)
            .await
            .unwrap();
        read(&wrapper, 2, 404);
        read(id, 2, if blocked == peer { 200 } else { 404 });
        sqlx::query("DELETE FROM fedis.local_blocks")
            .execute(&mut db)
            .await
            .unwrap();
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn reaction_deliveries() {
    use status_http::mutate;
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, _, _]) = local_accounts().await;
    grant(&mut db, alice, 1, "write").await;
    sqlx::raw_sql(
        "UPDATE fedis.user_tokens SET scopes=ARRAY['read','write'];
         SELECT fedis.cache_actor('https://peer.test/sam','sam','peer.test',
                                 'key','pem','https://peer.test/sam/inbox',NULL);
         INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
                                 content_html,audience)
         SELECT 65536,account_id,'https://peer.test/n','https://peer.test/n',now(),now(),
                'hello','public' FROM fedis.remote_actors",
    )
    .execute(&mut db)
    .await
    .unwrap();
    let action = |verb: &str| mutate("POST", &format!("65536/{verb}"), 1, "", &[200]);
    action("bookmark");
    action("unbookmark");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.deliveries")
            .fetch_one(&mut db)
            .await
            .unwrap(),
        0
    );
    action("favourite");
    action("favourite");
    let first = deliver(&mut db).await;
    assert_eq!(first["type"], "Like");
    assert_eq!(first["object"], "https://peer.test/n");
    action("unfavourite");
    action("favourite");
    // Make the new Like overtake the old Undo, as on a retry.
    sqlx::query(
        "UPDATE fedis.deliveries SET due=now()-interval '1 minute'
        WHERE id=(SELECT max(id) FROM fedis.deliveries)",
    )
    .execute(&mut db)
    .await
    .unwrap();
    let second = deliver(&mut db).await;
    assert_eq!(second["type"], "Like");
    assert_ne!(first["id"], second["id"]);
    assert!(deliver(&mut db).await.is_null());
    action("unfavourite");
    let undo = deliver(&mut db).await;
    assert_eq!(undo["type"], "Undo");
    assert_eq!(undo["object"]["id"], second["id"]);
    async fn expanded(db: &mut sqlx::PgConnection, expected: i64) {
        tokio::time::timeout(LIMIT, async {
            while sqlx::query_scalar::<_,i64>(
                "SELECT count(*) FROM fedis.deliveries WHERE event IS NOT NULL OR retirement IS NOT NULL",
            ).fetch_one(&mut *db).await.unwrap() < expected {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await.unwrap();
    }

    action("reblog");
    expanded(&mut db, 1).await;
    let previous = deliver(&mut db).await;
    assert_eq!(previous["type"], "Announce");
    action("unreblog");
    expanded(&mut db, 2).await;
    // Lose the first withdrawal. Mastodon would ignore a new Announce if
    // it overtook this retry and the old wrapper still existed there.
    let (job, token, retirement): (i64, i64, i64) =
        sqlx::query_as("SELECT * FROM fedis.claim_deliveries(1)")
            .fetch_one(&mut db)
            .await
            .unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT fedis.finish_delivery($1,$2,'temporary')")
            .bind(job)
            .bind(token)
            .fetch_one(&mut db)
            .await
            .unwrap()
    );
    action("reblog");
    expanded(&mut db, 3).await;
    action("favourite");
    assert_eq!(deliver(&mut db).await["type"], "Like");
    assert!(
        sqlx::query("SELECT * FROM fedis.claim_deliveries(1)")
            .fetch_optional(&mut db)
            .await
            .unwrap()
            .is_none()
    );
    sqlx::query("UPDATE fedis.deliveries SET due=now() WHERE id=$1")
        .bind(retirement)
        .execute(&mut db)
        .await
        .unwrap();
    sqlx::query("UPDATE fedis.jobs SET run_at=now() WHERE kind='deliver'")
        .execute(&mut db)
        .await
        .unwrap();
    let withdrawal = deliver(&mut db).await;
    assert_eq!(withdrawal["type"], "Undo");
    assert_eq!(withdrawal["object"]["id"], previous["id"]);
    let next = deliver(&mut db).await;
    assert_eq!(next["type"], "Announce");
    assert_ne!(next["id"], previous["id"]);
    action("unfavourite");
    assert_eq!(deliver(&mut db).await["type"], "Undo");
    action("unreblog");
    expanded(&mut db, 4).await;
    assert_eq!(deliver(&mut db).await["object"]["id"], next["id"]);

    action("favourite");
    action("reblog");
    expanded(&mut db, 5).await;
    sqlx::query("INSERT INTO fedis.local_blocks SELECT $1,account_id FROM fedis.remote_actors")
        .bind(alice)
        .execute(&mut db)
        .await
        .unwrap();
    assert!(deliver(&mut db).await.is_null());
    assert!(deliver(&mut db).await.is_null());
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn local_polls() {
    use status_http::{mutate, read};
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, carol]) = local_accounts().await;
    for (account, key) in [(alice, 1), (bob, 2), (carol, 3)] {
        grant(&mut admin, account, key, "write").await;
    }
    sqlx::query(
        "UPDATE fedis.user_tokens SET scopes=ARRAY['read','write'] WHERE scopes=ARRAY['write']",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    let post = |path: &str, key: u8, body: &str| {
        post_with_headers(
            path,
            "application/json",
            body,
            &format!("Authorization: Bearer {key:064x}\r\n"),
        )
    };
    let create = |extra: &str| {
        post(
            "/api/v1/statuses",
            1,
            &format!(
                r#"{{"status":"pick","visibility":"public","poll":{{"options":["a","b"],"hide_totals":true,"expires_in":600}}{extra}}}"#
            ),
        )
    };
    assert!(create(r#","media_ids":["1"]"#).starts_with("HTTP/1.1 422 "));
    let response = create("");
    assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
    let status: serde_json::Value =
        serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
    let id = status["id"].as_str().unwrap();
    let path = || {
        format!(
            "/api/v1/polls/{}",
            read(id, 0, 200)["poll"]["id"].as_str().unwrap()
        )
    };
    let first = path();
    assert_eq!(status["poll"], read(id, 1, 200)["poll"]);
    let vote = |url: &str, key, choices: &str| {
        post(
            &format!("{url}/votes"),
            key,
            &format!(r#"{{"choices":{choices}}}"#),
        )
    };
    for invalid in ["[]", "[0,1]", "[2]", "[-1]", "[0,0]"] {
        let response = vote(&first, 2, invalid);
        assert!(response.starts_with("HTTP/1.1 422 "), "{response}");
    }
    std::thread::scope(|s| {
        let other = s.spawn(|| vote(&first, 2, "[1]"));
        let mut responses = [vote(&first, 2, "[1]"), other.join().unwrap()];
        responses.sort();
        assert!(responses[0].starts_with("HTTP/1.1 200 "), "{responses:?}");
        assert!(responses[1].starts_with("HTTP/1.1 422 "));
    });
    let poll = feed(&first, 2, 200).1;
    assert_eq!(poll["votes_count"], 1);
    assert_eq!(poll["own_votes"], serde_json::json!([1]));
    assert!(poll["options"][1]["votes_count"].is_null());
    assert!(feed(&first, 0, 200).1.get("own_votes").is_none());
    mutate("PUT", id, 1, "status=new", &[200]);
    assert_eq!(feed(&first, 2, 200).1["votes_count"], 1);
    let edited = mutate(
        "PUT",
        id,
        1,
        r#"{"status":"new","poll":{"options":["a","b"],"multiple":true,"expires_in":300}}"#,
        &[200],
    );
    let second = path();
    assert_eq!(edited["poll"], read(id, 1, 200)["poll"]);
    assert_eq!(edited["poll"]["votes_count"], 0);
    assert_ne!(first, second);
    assert!(vote(&first, 3, "[0]").starts_with("HTTP/1.1 404 "));
    assert_eq!(feed(&second, 2, 200).1["votes_count"], 0);
    assert!(vote(&second, 2, "[1,1]").starts_with("HTTP/1.1 422 "));
    assert!(vote(&second, 2, "[0,1]").starts_with("HTTP/1.1 200 "));
    let poll = feed(&second, 2, 200).1;
    assert_eq!(poll["votes_count"], 2);
    assert_eq!(poll["voters_count"], 1);
    assert_eq!(poll["options"][0]["votes_count"], 1);
    mutate(
        "PUT",
        id,
        1,
        r#"{"status":"new","poll":{"options":["b","c"],"multiple":true,"expires_in":300,"hide_totals":true}}"#,
        &[200],
    );
    let third = path();
    assert_ne!(second, third);
    let history = read(&format!("{id}/history"), 2, 200);
    assert_eq!(history[0]["poll"]["options"][0]["title"], "a");
    assert_eq!(history[3]["poll"]["options"][0]["title"], "b");
    assert!(history[0]["poll"].get("own_votes").is_none());
    assert!(vote(&third, 2, "[1]").starts_with("HTTP/1.1 200 "));
    sqlx::query("BEGIN").execute(&mut admin).await.unwrap();
    sqlx::query("SELECT id FROM fedis.posts WHERE id=$1 FOR UPDATE")
        .bind(id.parse::<i64>().unwrap())
        .execute(&mut admin)
        .await
        .unwrap();
    let endpoint = format!("{third}/votes");
    let pending = std::thread::spawn(move || post(&endpoint, 3, r#"{"choices":[0]}"#));
    tokio::time::sleep(Duration::from_millis(100)).await;
    sqlx::query("UPDATE fedis.polls SET expires_at=clock_timestamp()")
        .execute(&mut admin)
        .await
        .unwrap();
    sqlx::query("COMMIT").execute(&mut admin).await.unwrap();
    assert!(pending.join().unwrap().starts_with("HTTP/1.1 422 "));
    let poll = feed(&third, 0, 200).1;
    assert_eq!(poll["expired"], true);
    assert_eq!(poll["votes_count"], 1);
    assert_eq!(poll["options"][1]["votes_count"], 1);
    sqlx::query("INSERT INTO fedis.local_blocks(blocker,blocked) VALUES ($1,$2)")
        .bind(alice)
        .bind(bob)
        .execute(&mut admin)
        .await
        .unwrap();
    feed(&third, 2, 404);
    assert!(vote(&third, 2, "[1]").starts_with("HTTP/1.1 404 "));
    mutate("DELETE", id, 1, "", &[200]);
    feed(&third, 0, 404);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT NOT EXISTS (SELECT FROM fedis.polls) AND NOT EXISTS (SELECT FROM fedis.ballots)"
        )
        .fetch_one(&mut admin)
        .await
        .unwrap()
    );
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn bounded_uploads() {
    use std::os::unix::fs::PermissionsExt;
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut admin, [alice, _, _]) = local_accounts().await;
    drop(server);
    let root = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let store = fedis::media::Store::open(root.path()).unwrap();
    grant(&mut admin, alice, 1, "write:media").await;
    grant(&mut admin, alice, 2, "read").await;
    grant(&mut admin, alice, 3, "write").await;
    let _server = wait_for_server(configured(
        &cluster.address(5432),
        "one.test",
        "serve",
        &[("FEDIS_MEDIA_ROOT", root.path().to_str().unwrap())],
    ));
    let media = "multipart/form-data; boundary=example";
    let part = |name: &str, data: &str| {
        format!("--example\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{data}\r\n")
    };
    let file = part("file", "private");
    let end = "--example--\r\n";
    let body = format!(
        "{file}{}{}{}{end}",
        part("thumbnail", "tiny"),
        part("description", "trees"),
        part("focus", "0.25,-1")
    );
    let auth = |key: u8| format!("Authorization: Bearer {key:064x}\r\n");
    let send = |key, data: &str, status: u16| {
        let response = post_with_headers("/api/v2/media", media, data, &auth(key));
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status} ")),
            "expected {status} got {response}"
        );
        response
    };
    send(0, &body, 401);
    send(2, &body, 403);
    send(1, &file, 422);
    send(1, &format!("{file}{file}{end}"), 422);
    send(1, &format!("{file}{}{end}", part("focus", "NaN,0")), 422);
    send(
        1,
        &format!("{file}{}{end}", part("thumbnail", &"a".repeat(8388608 - 6))),
        413,
    );
    assert_eq!(store.usage().unwrap().staging, 0);

    let mut socket = TcpStream::connect(HTTP).unwrap();
    socket.set_read_timeout(Some(LIMIT)).unwrap();
    write!(socket,"POST /api/v2/media HTTP/1.1\r\nHost: one.test\r\n{}Content-Type: {media}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{file}--example\r\n",auth(3),body.len()).unwrap();
    let deadline = Instant::now() + LIMIT;
    while store.usage().unwrap().staging != 7 {
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(10));
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.media_reservations")
            .fetch_one(&mut admin)
            .await
            .unwrap(),
        1
    );
    // Stall readiness at the schema check. All eight pool connections
    // must reach this lock while the upload waits for its next field.
    sqlx::raw_sql("BEGIN; LOCK TABLE fedis._sqlx_migrations IN ACCESS EXCLUSIVE MODE")
        .execute(&mut admin)
        .await
        .unwrap();
    let mut probes = vec![];
    for _ in 0..8 {
        let mut probe = TcpStream::connect(HTTP).unwrap();
        probe
            .write_all(b"GET /ready HTTP/1.1\r\nHost: one.test\r\nConnection: close\r\n\r\n")
            .unwrap();
        probes.push(probe);
    }
    while sqlx::query_scalar::<_,i64>("SELECT count(*) FROM pg_locks WHERE relation='fedis._sqlx_migrations'::regclass AND NOT granted").fetch_one(&mut admin).await.unwrap()!=8{
        assert!(Instant::now()<deadline);
        sleep(Duration::from_millis(5));
    }
    sqlx::query("COMMIT").execute(&mut admin).await.unwrap();
    drop(probes);
    sqlx::query("INSERT INTO fedis.membership_permissions SELECT id,'upload_media',false FROM fedis.account_memberships WHERE account_id=$1").bind(alice).execute(&mut admin).await.unwrap();
    socket
        .write_all(&body.as_bytes()[file.len() + "--example\r\n".len()..])
        .unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 403 "), "{response}");
    grant(&mut admin, alice, 1, "write:media").await;
    send(1, &body, 403);
    sqlx::query("DELETE FROM fedis.membership_permissions")
        .execute(&mut admin)
        .await
        .unwrap();
    assert_eq!(store.usage().unwrap().staging, 0);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.media_reservations")
            .fetch_one(&mut admin)
            .await
            .unwrap(),
        0
    );
    grant(&mut admin, alice, 1, "write:media").await;
    grant(&mut admin, alice, 3, "write").await;
    // Hold media claims until the quota and staging assertions have completed.
    sqlx::raw_sql(
        "CREATE FUNCTION public.defer_media() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN NEW.run_at := now()+interval '1 day'; RETURN NEW; END $$;
        CREATE TRIGGER defer_media BEFORE INSERT ON fedis.jobs FOR EACH ROW
        WHEN (NEW.kind='media') EXECUTE FUNCTION public.defer_media()",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    let response = send(1, &body, 202);
    let json: serde_json::Value =
        serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(json["url"], serde_json::Value::Null);
    assert_eq!(json["description"], "trees");
    assert_eq!(json["meta"]["focus"]["x"], 0.25);
    let id = json["id"].as_str().unwrap();
    assert_eq!(store.usage().unwrap().staging, 11);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT count(*)=2 AND sum(f.byte_count)=11
        FROM fedis.media m JOIN fedis.media_files f ON f.media_id=m.id
        JOIN fedis.jobs j ON j.kind='media' AND j.work_id=m.id
        WHERE m.id::text=$1 AND m.account_id=$2 AND m.state='processing'
        AND m.description='trees' AND m.focus_x=0.25 AND m.focus_y=-1
        AND NOT EXISTS (SELECT FROM fedis.media_reservations)"
        )
        .bind(id)
        .bind(alice)
        .fetch_one(&mut admin)
        .await
        .unwrap()
    );
    let post = post_with_headers(
        "/api/v1/statuses",
        "application/json",
        &format!(r#"{{"status":"test","visibility":"public","media_ids":["{id}"]}}"#),
        &auth(3),
    );
    assert!(post.starts_with("HTTP/1.1 422 "), "{post}");
    sqlx::query("INSERT INTO fedis.media_reservations(account_id,uploader) SELECT account_id,uploader FROM fedis.media CROSS JOIN generate_series(1,7)").execute(&mut admin).await.unwrap();
    send(1, &body, 507);
    sqlx::raw_sql(
        "DELETE FROM fedis.media_reservations;
        INSERT INTO fedis.media_reservations(account_id,uploader)
        SELECT -i, i FROM generate_series(1,127) i",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    send(1, &body, 507);
    sqlx::query("UPDATE fedis.media_reservations SET expires_at=now()")
        .execute(&mut admin)
        .await
        .unwrap();
    send(3, &body, 202);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn publish_media() {
    use fedis::media::{Storage, Store};
    use image::ImageEncoder;
    use std::os::unix::fs::PermissionsExt;
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut admin, [alice, bob, _]) = local_accounts().await;
    drop(server);
    let root = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let store = Store::open(root.path()).unwrap();
    grant(&mut admin, alice, 1, "write:media").await;
    grant(&mut admin, bob, 2, "write").await;
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&[3; 6], 2, 1, image::ExtendedColorType::Rgb8)
        .unwrap();
    let mut drafts = Vec::new();
    let video = b"YUV4MPEG2 W2 H2 F2:1 Ip A1:1 C420jpeg XGPS_here\nFRAME\nabcdefFRAME\nghijkl";
    for data in [png.as_slice(), b"invalid", video] {
        let file = store.write(Storage::Staging, data, 1024).unwrap();
        let id:i64=sqlx::query_scalar("INSERT INTO fedis.media(account_id,uploader) SELECT account_id,id FROM fedis.account_memberships WHERE account_id=$1 RETURNING id").bind(alice).fetch_one(&mut admin).await.unwrap();
        sqlx::query("INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type) VALUES($1,$2,1,'input',$3,'application/octet-stream')").bind(file.key.as_str()).bind(id).bind(file.bytes as i64).execute(&mut admin).await.unwrap();
        sqlx::query("SELECT fedis.enqueue('media',$1)")
            .bind(id)
            .execute(&mut admin)
            .await
            .unwrap();
        drafts.push((id, file));
    }
    let (id, source) = &drafts[0];
    let job:i64=sqlx::query_scalar("UPDATE fedis.jobs SET generation=1,lease_until=now()+interval '1 minute' WHERE kind='media' AND work_id=$1 RETURNING id").bind(id).fetch_one(&mut admin).await.unwrap();
    let stale = || {
        sqlx::query_scalar::<_, String>(
            "SELECT fedis.publish_media($1,1,1,$2,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL)",
        )
        .bind(job)
        .bind(source.key.as_str())
    };
    sqlx::query("UPDATE fedis.media SET version=2 WHERE id=$1")
        .bind(id)
        .execute(&mut admin)
        .await
        .unwrap();
    assert_eq!(stale().fetch_one(&mut admin).await.unwrap(), "changed");
    sqlx::query("UPDATE fedis.jobs SET lease_until=now()-interval '1 second' WHERE id=$1")
        .bind(job)
        .execute(&mut admin)
        .await
        .unwrap();
    assert_eq!(
        stale()
            .fetch_one(&mut admin)
            .await
            .unwrap_err()
            .as_database_error()
            .unwrap()
            .code()
            .as_deref(),
        Some("42501")
    );
    sqlx::query("UPDATE fedis.media_files SET version=2 WHERE media_id=$1")
        .bind(id)
        .execute(&mut admin)
        .await
        .unwrap();
    // Simulate transient staging unavailability.
    let path = root.path().join(source.key.as_str());
    let missing = root.path().join("offline");
    std::fs::rename(&path, &missing).unwrap();
    // Hold a deletion open across the worker's read and durable writes.
    let mut deletion = connect(&cluster.primary()).await.unwrap();
    sqlx::query("BEGIN").execute(&mut deletion).await.unwrap();
    sqlx::query("UPDATE fedis.media SET state='retired' WHERE id=$1")
        .bind(drafts[2].0)
        .execute(&mut deletion)
        .await
        .unwrap();
    let _server = wait_for_server(configured(
        &cluster.address(5432),
        "one.test",
        "serve",
        &[("FEDIS_MEDIA_ROOT", root.path().to_str().unwrap())],
    ));
    probe_instance_response("/api/v2/instance", 200, true);
    let poll = |draft: i64, key: u8, status: u16| {
        let mut socket = TcpStream::connect(HTTP).unwrap();
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        write!(socket,"GET /api/v1/media/{draft} HTTP/1.1\r\nHost: one.test\r\nAuthorization: Bearer {key:064x}\r\nConnection: close\r\n\r\n").unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status} ")),
            "{response}"
        );
        assert!(response.contains("no-store"));
        response
    };
    let deadline = Instant::now() + LIMIT;
    while store.usage().unwrap().durable == 0 {
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(5));
    }
    sqlx::query("COMMIT").execute(&mut deletion).await.unwrap();
    while !sqlx::query_scalar::<_,bool>("SELECT count(*)=1 AND bool_and(generation=2 AND lease_until IS NULL AND run_at>now()) FROM fedis.jobs WHERE kind='media'").fetch_one(&mut admin).await.unwrap(){
        assert!(Instant::now()<deadline);sleep(Duration::from_millis(10));
    }
    poll(*id, 1, 206);
    poll(*id, 2, 404);
    poll(drafts[1].0, 1, 422);
    poll(drafts[2].0, 1, 404);
    std::fs::rename(missing, path).unwrap();
    sqlx::query("UPDATE fedis.jobs SET run_at=now() WHERE kind='media'")
        .execute(&mut admin)
        .await
        .unwrap();
    while sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM fedis.jobs WHERE kind='media')")
        .fetch_one(&mut admin)
        .await
        .unwrap()
    {
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(10));
    }
    assert!(stale().fetch_one(&mut admin).await.is_err());
    let response = poll(*id, 1, 200);
    assert!(response.contains(&format!("https://one.test/media/{id}/2/full")));
    assert!(!response.contains(source.key.as_str()));
    poll(*id, 2, 404);
    assert!(sqlx::query_scalar::<_,bool>("SELECT count(*)=2 AND bool_and(media_id=$1 AND version=2 AND content_type=CASE rendition WHEN 'full' THEN 'image/png' ELSE 'image/jpeg' END AND width=2 AND height=1) FROM fedis.media_files WHERE rendition IN ('full','preview')").bind(id).fetch_one(&mut admin).await.unwrap());
    fn wave(frames: u32) -> Vec<u8> {
        let mut bytes = b"RIFF".to_vec();
        bytes.extend((36 + 16 + frames * 2).to_le_bytes());
        bytes.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        bytes.extend(8000_u32.to_le_bytes());
        bytes.extend(16000_u32.to_le_bytes());
        bytes.extend(b"\x02\0\x10\0LIST\x08\0\0\0GPS_heredata");
        bytes.extend((frames * 2).to_le_bytes());
        bytes.resize(bytes.len() + frames as usize * 2, 0);
        bytes
    }
    let mut gif = gif::Encoder::new(Vec::new(), 2, 1, &[0, 0, 0, 255, 255, 255]).unwrap();
    for index in [0, 1] {
        gif.write_frame(&gif::Frame {
            width: 2,
            height: 1,
            delay: 50,
            buffer: vec![index; 2].into(),
            ..Default::default()
        })
        .unwrap();
    }
    for (input, thumbnail, status) in [
        (video.to_vec(), None, 200),
        (video.to_vec(), Some(png.as_slice()), 200),
        (video.to_vec(), Some(b"broken".as_slice()), 422),
        (gif.into_inner().unwrap(), None, 200),
        (wave(480000), Some(png.as_slice()), 200),
        (wave(8000), None, 200),
        (wave(480001), None, 422),
        (b"RIFFinvalid".to_vec(), None, 422),
        (wave(1), Some(b"broken".as_slice()), 422),
    ] {
        let id:i64=sqlx::query_scalar("INSERT INTO fedis.media(account_id,uploader) SELECT account_id,id FROM fedis.account_memberships WHERE account_id=$1 RETURNING id").bind(alice).fetch_one(&mut admin).await.unwrap();
        let mut keys = Vec::new();
        for (role, data) in [
            ("input", Some(input.as_slice())),
            ("thumbnail_input", thumbnail),
        ] {
            if let Some(data) = data {
                let file = store.write(Storage::Staging, data, 8388608).unwrap();
                sqlx::query("INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type) VALUES($1,$2,1,$3,$4,'application/octet-stream')").bind(file.key.as_str()).bind(id).bind(role).bind(file.bytes as i64).execute(&mut admin).await.unwrap();
                keys.push(file.key);
            }
        }
        sqlx::query("SELECT fedis.enqueue('media',$1)")
            .bind(id)
            .execute(&mut admin)
            .await
            .unwrap();
        let deadline = Instant::now() + LIMIT;
        while keys.iter().any(|k| root.path().join(k.as_str()).exists()) {
            assert!(Instant::now() < deadline);
            sleep(Duration::from_millis(10));
        }
        let response = poll(id, 1, status);
        for key in keys {
            assert!(!response.contains(key.as_str()));
        }
        let files:Vec<(String,String)>=sqlx::query_as("SELECT object_key,content_type FROM fedis.media_files WHERE media_id=$1 ORDER BY rendition").bind(id).fetch_all(&mut admin).await.unwrap();
        if status == 422 {
            assert!(files.is_empty());
            continue;
        }
        let body: serde_json::Value =
            serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
        if !input.starts_with(b"RIFF") {
            let animated = input.starts_with(b"GIF");
            assert_eq!(body["type"], if animated { "gifv" } else { "video" });
            assert_eq!(
                body["meta"]["original"],
                serde_json::json!({"width":2,"height":if animated{1}else{2},"duration":1.0})
            );
            assert_eq!(files.len(), 2);
            assert_eq!(
                files[0].1,
                if animated {
                    "image/gif"
                } else {
                    "video/x-yuv4mpeg"
                }
            );
            let normalized = std::fs::read(root.path().join(&files[0].0)).unwrap();
            assert!(!normalized.windows(8).any(|s| s == b"GPS_here"));
            assert_eq!(files[1].1, "image/jpeg");
            let preview =
                image::load_from_memory(&std::fs::read(root.path().join(&files[1].0)).unwrap())
                    .unwrap();
            assert_eq!(
                preview.height(),
                if animated || thumbnail.is_some() {
                    1
                } else {
                    2
                }
            );
            continue;
        }
        assert_eq!(body["type"], "audio");
        assert_eq!(
            body["meta"]["original"]["duration"],
            if thumbnail.is_some() { 60.0 } else { 1.0 }
        );
        assert_eq!(body["preview_url"].is_string(), thumbnail.is_some());
        assert_eq!(files.len(), 1 + usize::from(thumbnail.is_some()));
        assert_eq!(files[0].1, "audio/wav");
        let normalized = std::fs::read(root.path().join(&files[0].0)).unwrap();
        assert_eq!(normalized.len(), input.len() - 16);
        assert!(!normalized.windows(8).any(|s| s == b"GPS_here"));
        if thumbnail.is_some() {
            assert_eq!(files[1].1, "image/jpeg");
            assert_eq!(body["meta"]["small"]["width"], 2);
        }
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn manage_drafts() {
    use image::ImageEncoder;
    use std::os::unix::fs::PermissionsExt;
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut admin, [alice, bob, _]) = local_accounts().await;
    drop(server);
    let root = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    grant(&mut admin, alice, 1, "write:media").await;
    grant(&mut admin, bob, 2, "write").await;
    let _server = wait_for_server(configured(
        &cluster.address(5432),
        "one.test",
        "serve",
        &[("FEDIS_MEDIA_ROOT", root.path().to_str().unwrap())],
    ));
    let request = |method: &str, path: &str, key: u8, body: &[u8], status: u16| {
        let mut socket = TcpStream::connect(HTTP).unwrap();
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        let ty = if body.starts_with(b"{") {
            "application/json"
        } else {
            "multipart/form-data; boundary=example"
        };
        write!(socket,"{method} {path} HTTP/1.1\r\nHost: one.test\r\nAuthorization: Bearer {key:064x}\r\nContent-Type: {ty}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
        socket.write_all(body).unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status} ")),
            "{method} {path} {status} {response}"
        );
        assert!(response.contains("no-store"));
        serde_json::from_str::<serde_json::Value>(response.split_once("\r\n\r\n").unwrap().1)
            .unwrap()
    };
    let part = |field: &str, data: &[u8]| {
        [
            format!("--example\r\nContent-Disposition: form-data; name=\"{field}\"\r\n\r\n")
                .as_bytes(),
            data,
            b"\r\n--example--\r\n",
        ]
        .concat()
    };
    let video = part(
        "file",
        b"YUV4MPEG2 W2 H2 F2:1 Ip A1:1 C420jpeg\nFRAME\nabcdefFRAME\nghijkl",
    );
    let ready = request("POST", "/api/v1/media", 1, &video, 200);
    assert_eq!(ready["type"], "video");
    assert!(ready["url"].is_string());
    request("POST", "/api/v1/media", 1, &part("file", b"invalid"), 422);
    sqlx::raw_sql("CREATE FUNCTION fedis.hold_media() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN NEW.run_at=now()+interval '1 hour'; RETURN NEW; END $$;
    CREATE TRIGGER hold_media BEFORE INSERT ON fedis.jobs FOR EACH ROW WHEN (NEW.kind='media') EXECUTE FUNCTION fedis.hold_media()").execute(&mut admin).await.unwrap();
    let pending = request("POST", "/api/v2/media", 1, &video, 202);
    assert_eq!(pending["type"], "unknown");
    assert!(pending["url"].is_null());
    let start = Instant::now();
    let fallback = request("POST", "/api/v1/media", 1, &video, 202);
    assert!(start.elapsed() >= Duration::from_secs(3) && start.elapsed() < LIMIT);
    assert!(fallback["url"].is_null());
    let id = pending["id"].as_str().unwrap();
    let path = format!("/api/v1/media/{id}");
    request("DELETE", &path, 2, b"", 404);
    request("PUT", &path, 2, br#"{"description":"unauthorized"}"#, 404);
    request("PUT", &path, 1, br#"{"focus":"NaN,0"}"#, 422);
    let meta = request(
        "PUT",
        &path,
        1,
        br#"{"description":"sky","focus":"-1,0.5"}"#,
        206,
    );
    assert_eq!(meta["meta"]["focus"], serde_json::json!({"x":-1.0,"y":0.5}));
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&[3; 6], 2, 1, image::ExtendedColorType::Rgb8)
        .unwrap();
    request("PUT", &path, 1, &part("thumbnail", b"old"), 206);
    request("PUT", &path, 1, &part("thumbnail", &png), 206);
    assert_eq!(
        fedis::media::Store::open(root.path())
            .unwrap()
            .usage()
            .unwrap()
            .staging,
        (png.len() + 2 * b"YUV4MPEG2 W2 H2 F2:1 Ip A1:1 C420jpeg\nFRAME\nabcdefFRAME\nghijkl".len())
            as u64
    );
    request(
        "DELETE",
        &format!("/api/v1/media/{}", fallback["id"].as_str().unwrap()),
        1,
        b"",
        200,
    );
    sqlx::query("UPDATE fedis.jobs SET run_at=now() WHERE kind='media'")
        .execute(&mut admin)
        .await
        .unwrap();
    let deadline = Instant::now() + LIMIT;
    while sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM fedis.jobs WHERE kind='media')")
        .fetch_one(&mut admin)
        .await
        .unwrap()
    {
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(10));
    }
    let done = request("GET", &path, 1, b"", 200);
    assert_eq!(done["description"], "sky");
    assert_eq!(done["meta"]["small"]["height"], 1);
    assert_eq!(done["url"], format!("https://one.test/media/{id}/3/full"));
    request("PUT", &path, 1, &part("thumbnail", b"bad"), 422);
    let changed = request("PUT", &path, 1, &part("thumbnail", &png), 200);
    assert_eq!(
        changed["url"],
        format!("https://one.test/media/{id}/4/full")
    );
    sqlx::query("INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,content_html,audience,source_text) VALUES(65536,$1,'https://one.test/post','https://one.test/post',now(),now(),'post','public','post')").bind(alice).execute(&mut admin).await.unwrap();
    sqlx::query("UPDATE fedis.media SET post_id=65536 WHERE id=$1")
        .bind(id.parse::<i64>().unwrap())
        .execute(&mut admin)
        .await
        .unwrap();
    request("DELETE", &path, 1, b"", 422);
    request("PUT", &path, 1, br#"{"focus":"0,0"}"#, 404);
    let free = format!("/api/v1/media/{}", ready["id"].as_str().unwrap());
    request("DELETE", &free, 1, b"", 200);
    request("GET", &free, 1, b"", 404);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn post_media_revisions() {
    use status_http::{mutate, read};
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut admin, [alice, bob, _]) = local_accounts().await;
    drop(server);
    let (_root, _server) = serve_with_store(&cluster);
    grant(&mut admin, alice, 1, "write").await;
    grant(&mut admin, bob, 2, "write").await;
    sqlx::query("UPDATE fedis.user_tokens SET scopes=ARRAY['read','write']")
        .execute(&mut admin)
        .await
        .unwrap();
    sqlx::query("INSERT INTO fedis.media(account_id,uploader,kind,state,description,focus_x,focus_y)
        SELECT account_id,id,k,'ready','original',0,1 FROM fedis.account_memberships
        CROSS JOIN unnest(ARRAY['image','gifv','video','audio','image','image']) WITH ORDINALITY t(k,n)
        WHERE account_id=$1 ORDER BY n").bind(alice).execute(&mut admin).await.unwrap();
    sqlx::query("INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type)
        SELECT 'd'||lpad(id::text,64,'0'),id,version,'full',10,'image/png' FROM fedis.media").execute(&mut admin).await.unwrap();
    let create = |key: u8, ids: &str| {
        let response = post_with_headers(
            "/api/v1/statuses",
            "application/json",
            &format!(r#"{{"status":"one","visibility":"public","media_ids":[{ids}]}}"#),
            &format!("Authorization: Bearer {key:064x}\r\n"),
        );
        assert!(
            response.starts_with("HTTP/1.1 200 ") || response.starts_with("HTTP/1.1 422 "),
            "{response}"
        );
        serde_json::from_str::<serde_json::Value>(response.split_once("\r\n\r\n").unwrap().1)
            .unwrap()
    };
    for bad in [
        r#""1","3""#,
        r#""4","1""#,
        r#""1","1""#,
        r#""1","2","3","4","5""#,
        r#""1","99""#,
    ] {
        assert!(create(1, bad)["error"].is_string());
    }
    assert!(create(2, r#""1""#)["error"].is_string());
    let claim = || create(1, r#""1""#);
    let (a, b) = std::thread::scope(|s| {
        let a = s.spawn(claim);
        (claim(), a.join().unwrap())
    });
    assert_ne!(a["id"].is_string(), b["id"].is_string());
    let first = if a["id"].is_string() { a } else { b };
    let id = first["id"].as_str().unwrap();
    assert_eq!(first["media_attachments"][0]["id"], "1");
    mutate(
        "PUT",
        id,
        1,
        r#"{"status":"two","media_ids":["2","1"]}"#,
        &[200],
    );
    mutate(
        "PUT",
        id,
        1,
        r#"{"status":"three","media_ids":["1","2"],"media_attributes":[{"id":"1","description":"new","focus":"1,-1"}]}"#,
        &[200],
    );
    mutate("PUT", id, 1, "status=four", &[200]);
    let terms = |id: &str| {
        sqlx::query_scalar::<_, Vec<String>>(
            "SELECT tsvector_to_array(terms) FROM fedis.post_search WHERE post_id=$1",
        )
        .bind(id.parse::<i64>().unwrap())
    };
    assert_eq!(
        terms(id).fetch_one(&mut admin).await.unwrap(),
        ["four", "new", "original"]
    );
    let history = read(&format!("{id}/history"), 0, 200);
    assert_eq!(history[1]["media_attachments"][0]["type"], "gifv");
    assert_eq!(
        history[1]["media_attachments"][1]["description"],
        "original"
    );
    assert_eq!(history[1]["media_attachments"][1]["meta"]["focus"]["y"], 1);
    assert_eq!(history[2]["media_attachments"][0]["description"], "new");
    assert_eq!(history[2]["media_attachments"][0]["meta"]["focus"]["y"], -1);
    assert_eq!(
        history[2]["media_attachments"],
        history[3]["media_attachments"]
    );
    assert_eq!(
        history[3]["media_attachments"],
        read(id, 0, 200)["media_attachments"]
    );
    mutate(
        "PUT",
        id,
        1,
        r#"{"status":"remove","media_ids":[]}"#,
        &[200],
    );
    assert_eq!(read(id, 0, 200)["media_attachments"], serde_json::json!([]));
    assert_eq!(terms(id).fetch_one(&mut admin).await.unwrap(), ["remove"]);
    assert!(create(1, r#""2""#)["error"].is_string());
    let plain = create(1, "");
    let id = plain["id"].as_str().unwrap();
    let edit = |body: &str| mutate("PUT", id, 1, body, &[200, 422])["id"].is_string();
    std::thread::scope(|s| {
        let file = s.spawn(|| edit(r#"{"status":"file","media_ids":["3"]}"#));
        let poll = edit(r#"{"status":"poll","poll":{"options":["a","b"],"expires_in":600}}"#);
        assert_ne!(poll, file.join().unwrap());
        assert_eq!(create(1, r#""3""#)["id"].is_string(), poll);
    });
    assert_eq!(
        read(&format!("{id}/history"), 0, 200)
            .as_array()
            .unwrap()
            .len(),
        2
    );
    // Permission changes revoke tokens. Exercise a fresh status grant while denied.
    sqlx::query("INSERT INTO fedis.membership_permissions SELECT id,'upload_media',false FROM fedis.account_memberships WHERE account_id=$1").bind(alice).execute(&mut admin).await.unwrap();
    grant(&mut admin, alice, 3, "write:statuses").await;
    assert!(
        post_with_headers(
            "/api/v1/statuses",
            "application/json",
            r#"{"status":"denied upload","visibility":"public","media_ids":["5"]}"#,
            &format!("Authorization: Bearer {:064x}\r\n", 3)
        )
        .starts_with("HTTP/1.1 403 ")
    );
    let original = first["id"].as_str().unwrap();
    mutate(
        "PUT",
        original,
        3,
        r#"{"status":"blocked","media_ids":["1","5"]}"#,
        &[403],
    );
    mutate(
        "PUT",
        original,
        3,
        r#"{"status":"restored","media_ids":["2","1"],"media_attributes":[{"id":"2","description":"edited"}]}"#,
        &[200],
    );
    assert_eq!(
        read(original, 0, 200)["media_attachments"][0]["description"],
        "edited"
    );
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn authorized_media_reads() {
    use actpub_httpsig::{CavageSigner, RsaBits, SigningKey};
    use fedis::media::{Storage, Store};
    use std::{os::unix::fs::PermissionsExt, time::SystemTime};
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut db, [alice, bob, _]) = local_accounts().await;
    drop(server);
    let root = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let store = Store::open(root.path()).unwrap();
    let _server = wait_for_server(configured(
        &cluster.address(5432),
        "one.test",
        "serve",
        &[
            ("FEDIS_MEDIA_ROOT", root.path().to_str().unwrap()),
            ("FEDIS_ACTOR_KEY", &"ab".repeat(32)),
        ],
    ));
    grant(&mut db, alice, 1, "write").await;
    grant(&mut db, bob, 2, "read:statuses").await;
    sqlx::query(
        "UPDATE fedis.user_tokens SET scopes=ARRAY['read','write'] WHERE scopes=ARRAY['write']",
    )
    .execute(&mut db)
    .await
    .unwrap();
    for _ in 0..2 {
        let id:i64=sqlx::query_scalar("INSERT INTO fedis.media(account_id,uploader,kind,state) SELECT account_id,id,'image','ready' FROM fedis.account_memberships WHERE account_id=$1 RETURNING id").bind(alice).fetch_one(&mut db).await.unwrap();
        for (variant, bytes) in [("full", "123456789"), ("preview", "tiny")] {
            let file = store.write(Storage::Durable, bytes.as_bytes(), 20).unwrap();
            sqlx::query("INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type) VALUES($1,$2,1,$3,$4,'image/png')").bind(file.key.as_str()).bind(id).bind(variant).bind(bytes.len() as i64).execute(&mut db).await.unwrap();
        }
    }
    let request = |method: &str, path: &str, auth: &str, extra: &str, status: u16, body: &str| {
        let mut socket = TcpStream::connect(HTTP).unwrap();
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        write!(
            socket,
            "{method} {path} HTTP/1.1\r\nHost: one.test\r\n{auth}{extra}Connection: close\r\n\r\n"
        )
        .unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        let (headers, got) = response.split_once("\r\n\r\n").unwrap();
        assert!(
            headers.starts_with(&format!("HTTP/1.1 {status} ")),
            "{response}"
        );
        assert_eq!(got, body);
        // Only the public post has the second file.
        let policy = if path.starts_with("/media/2/") && matches!(status, 200 | 206 | 304) {
            "cache-control: private, max-age=300"
        } else {
            "cache-control: private, no-store"
        };
        assert!(headers.contains(policy), "{method} {path}: {headers}");
        if status == 404 {
            for name in ["etag:", "content-range:", "location:", "accept-ranges:"] {
                assert!(!headers.contains(name));
            }
        }
        headers.to_string()
    };
    let owner = format!("Authorization: Bearer {:064x}\r\n", 1);
    let reader = format!("Authorization: Bearer {:064x}\r\n", 2);
    let full = "/media/1/1/full";
    let preview = "/media/1/1/preview";
    let range = "Range: bytes=2-4\r\n";
    request("GET", full, "", range, 404, "");
    request("HEAD", preview, &reader, "", 404, "");
    request("GET", preview, &owner, "", 200, "tiny");
    request("GET", "/media/1/1/input", &owner, "", 404, "");
    let publish = |visibility: &str, id: u8| {
        let response = post_with_headers(
            "/api/v1/statuses",
            "application/json",
            &format!(r#"{{"status":"one","visibility":"{visibility}","media_ids":["{id}"]}}"#),
            &owner,
        );
        assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
        serde_json::from_str::<serde_json::Value>(response.split_once("\r\n\r\n").unwrap().1)
            .unwrap()
    };
    let open = "/media/2/1/full";
    request("GET", open, &reader, "", 404, "");
    let public = publish("public", 2);
    request("GET", open, "", "", 200, "123456789");
    request("HEAD", open, "", "", 200, "");
    request("GET", open, "", range, 206, "345");
    request("GET", open, "", "Range: bytes=9-\r\n", 416, "");
    let known = "If-None-Match: \"2-1-full\"\r\n";
    request("GET", open, "", known, 304, "");
    // A kept copy is no reason to skip the check on the next request.
    sqlx::query("INSERT INTO fedis.local_blocks VALUES($1,$2)")
        .bind(alice)
        .bind(bob)
        .execute(&mut db)
        .await
        .unwrap();
    request("GET", open, &reader, known, 404, "");
    request("GET", open, "", known, 304, "");
    sqlx::query("DELETE FROM fedis.local_blocks")
        .execute(&mut db)
        .await
        .unwrap();
    request("GET", open, &reader, known, 304, "");
    status_http::mutate("DELETE", public["id"].as_str().unwrap(), 1, "", &[200]);
    request("GET", open, "", known, 404, "");
    let post = publish("private", 1);
    let headers = request("HEAD", full, &owner, "", 200, "");
    for name in [
        "content-length: 9",
        "content-type: image/png",
        "x-content-type-options: nosniff",
        "accept-ranges: bytes",
    ] {
        assert!(headers.contains(name), "{headers}");
    }
    let tag = headers
        .split_once("etag: ")
        .unwrap()
        .1
        .lines()
        .next()
        .unwrap();
    let cond = format!("If-None-Match: W/{tag}\r\n");
    request("GET", full, &owner, &cond, 304, "");
    request("GET", full, "", &cond, 404, "");
    request("GET", full, &reader, range, 404, "");
    request("GET", full, &owner, "Range: bytes=-2\r\n", 206, "89");
    request(
        "GET",
        full,
        &owner,
        "Range: bytes=7-\r\nIf-Range: \"old\"\r\n",
        200,
        "123456789",
    );
    for bad in ["9-", "1-2,4-5", "-0"] {
        assert!(
            request(
                "GET",
                full,
                &owner,
                &format!("Range: bytes={bad}\r\n"),
                416,
                ""
            )
            .contains("content-range: bytes */9")
        );
    }
    let mut signed = vec![];
    for (actor, name) in [
        ("https://peer.test/users/sam", "sam"),
        ("https://peer.test/actor", "instance"),
    ] {
        let key = SigningKey::generate_rsa(RsaBits::Rsa2048).unwrap();
        let kid = format!("{actor}#key");
        sqlx::query(
            "SELECT fedis.cache_actor($1,$2,'peer.test',$3,$4,'https://peer.test/inbox',null)",
        )
        .bind(actor)
        .bind(name)
        .bind(&kid)
        .bind(key.verifying_key().to_pem())
        .execute(&mut db)
        .await
        .unwrap();
        let date = httpdate::fmt_http_date(SystemTime::now());
        let mut req = axum::http::Request::builder()
            .uri(full)
            .header("host", "one.test")
            .header("date", &date)
            .body(axum::body::Bytes::new())
            .unwrap();
        CavageSigner::new(&key, &kid)
            .with_headers(vec!["host", "date", "(request-target)"])
            .sign(&mut req)
            .unwrap();
        signed.push(format!(
            "Date: {date}\r\nSignature: {}\r\n",
            req.headers()["signature"].to_str().unwrap()
        ));
    }
    sqlx::query("INSERT INTO fedis.local_follows(follower,followed,active) SELECT id,$1,true FROM fedis.accounts WHERE username='sam' OR id=$2").bind(alice).bind(bob).execute(&mut db).await.unwrap();
    for auth in [&signed[0], &reader] {
        assert!(
            request("GET", full, auth, range, 206, "345").contains("content-range: bytes 2-4/9")
        );
    }
    request("GET", preview, &reader, "", 200, "tiny");
    request("GET", full, &signed[1], range, 404, "");
    sqlx::query("DELETE FROM fedis.local_follows")
        .execute(&mut db)
        .await
        .unwrap();
    for auth in [&signed[0], &reader] {
        request("GET", full, auth, range, 404, "");
    }
    request("GET", preview, &reader, "", 404, "");
    status_http::mutate("DELETE", post["id"].as_str().unwrap(), 1, "", &[200]);
    request("GET", full, &owner, range, 404, "");
    request("HEAD", preview, &owner, "", 404, "");
    request("GET", full, &owner, &cond, 404, "");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn retire_media() {
    use fedis::media::{Storage, Store};
    use std::{fs, os::unix::fs::PermissionsExt};
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut admin, [alice, _, _]) = local_accounts().await;
    drop(server);
    grant(&mut admin, alice, 1, "write").await;
    let root = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let store = Store::open(root.path()).unwrap();
    let write = |storage, n: u8| {
        let file = store.write(storage, &[n; 10][..], 10).unwrap();
        let path = root.path().join(file.key.as_str());
        fs::File::open(&path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        path
    };
    sqlx::query(
        "INSERT INTO fedis.media(account_id,uploader,kind,state,created_at)
        SELECT account_id,id,'image','ready',now()-interval '25 hours'
        FROM fedis.account_memberships CROSS JOIN generate_series(1,5)
        WHERE account_id=$1",
    )
    .bind(alice)
    .execute(&mut admin)
    .await
    .unwrap();
    for n in 1..=5 {
        let path = write(Storage::Durable, n);
        sqlx::query("INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type)
            VALUES($1,$2,1,'full',10,'image/png')")
            .bind(path.file_name().unwrap().to_str().unwrap()).bind(n as i64)
            .execute(&mut admin).await.unwrap();
    }
    sqlx::raw_sql(
        "UPDATE fedis.media SET backup_hold=true WHERE id=4;
        SELECT fedis.enqueue('media',3);
        UPDATE fedis.jobs SET generation=1,lease_until=now()+interval '1 minute' WHERE kind='media';",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    let mut racing = connect(&cluster.primary()).await.unwrap();
    sqlx::raw_sql(
        r#"BEGIN;
        SELECT fedis.publish(token_digest,NULL,'body','',false,NULL,'public','{}',
            attachments=>'[{"id":"1"}]') FROM fedis.user_tokens;
        UPDATE fedis.media SET evidence_hold=true WHERE id=2;
        SELECT fedis.finish_job(id,generation,3600) FROM fedis.jobs WHERE kind='media';
        UPDATE fedis.media SET version=2 WHERE id=5;"#,
    )
    .execute(&mut racing)
    .await
    .unwrap();
    let sweep = || sqlx::query_scalar::<_, String>("SELECT fedis.retire_media()");
    assert!(sweep().fetch_all(&mut admin).await.unwrap().is_empty());
    assert!(
        sqlx::query_scalar::<_, String>("SELECT fedis.media_orphans(ARRAY['d'||repeat('0',64)])")
            .fetch_all(&mut admin)
            .await
            .unwrap()
            .is_empty()
    );
    sqlx::query("COMMIT").execute(&mut racing).await.unwrap();
    // Removing the attachment keeps revision one. The retry remains queued.
    sqlx::query("SELECT fedis.edit_status((SELECT post_id FROM fedis.media WHERE id=1),token_digest,'edit',NULL,'[]') FROM fedis.user_tokens")
        .execute(&mut admin).await.unwrap();
    let stale = write(Storage::Staging, 6);
    let lost = write(Storage::Durable, 7);
    let cache = write(Storage::Cache, 8);
    let fresh = store.write(Storage::Durable, &b"x"[..], 1).unwrap();
    let worker = configured(
        &cluster.address(5432),
        "one.test",
        "worker",
        &[("FEDIS_MEDIA_ROOT", root.path().to_str().unwrap())],
    );
    let deadline = Instant::now() + LIMIT;
    while store.usage().unwrap().durable != 41 || stale.exists() || lost.exists() || cache.exists()
    {
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(20));
    }
    drop(worker);
    assert!(root.path().join(fresh.key.as_str()).exists());
    assert!(sweep().fetch_all(&mut admin).await.unwrap().is_empty());
    use sqlx::Connection;
    let mut restored = sqlx::PgConnection::connect_with(&cluster.standby())
        .await
        .unwrap();
    let rows: Vec<(i64,String,i64,String)> = sqlx::query_as(
        "SELECT id,object_key,byte_count,state FROM fedis.media JOIN fedis.media_files ON id=media_id ORDER BY id")
        .fetch_all(&mut restored).await.unwrap();
    assert_eq!(rows.len(), 4);
    for (id, key, len, state) in rows {
        assert_eq!(
            state,
            if matches!(id, 2 | 4) {
                "retired"
            } else {
                "ready"
            }
        );
        assert_eq!(
            fs::read(root.path().join(key)).unwrap(),
            vec![id as u8; len as usize]
        );
    }
    sqlx::raw_sql("SELECT fedis.delete_status((SELECT post_id FROM fedis.media WHERE id=1),token_digest) FROM fedis.user_tokens;
        UPDATE fedis.media SET evidence_hold=false, backup_hold=false;").execute(&mut admin).await.unwrap();
    assert_eq!(sweep().fetch_all(&mut admin).await.unwrap().len(), 3);
    assert!(sweep().fetch_all(&mut admin).await.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn search_library() -> Result<(), sqlx::Error> {
    use sha2::{Digest, Sha256};
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut admin, [team, jo, author]) = local_accounts().await;
    grant(&mut admin, team, 1, "read").await;
    grant(&mut admin, jo, 2, "read").await;
    grant(&mut admin, team, 3, "read:statuses").await;
    sqlx::raw_sql("DO $$
        DECLARE
            team_id bigint := (SELECT id FROM fedis.accounts WHERE username='alice');
            jo_id bigint := (SELECT id FROM fedis.accounts WHERE username='bob');
            author_id_value bigint := (SELECT id FROM fedis.accounts WHERE username='carol');
        BEGIN
        WITH member AS (
            INSERT INTO fedis.account_memberships(account_id,user_id,role)
            SELECT team_id,user_id,'editor' FROM fedis.account_memberships WHERE account_id=jo_id
            RETURNING id
        )
        UPDATE fedis.user_tokens SET membership_id=(SELECT id FROM member)
        WHERE membership_id IN (SELECT id FROM fedis.account_memberships WHERE account_id=jo_id);
        UPDATE fedis.accounts SET indexable=true WHERE id=author_id_value;
        INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
            audience,source_text,content_html)
        SELECT n,CASE WHEN n IN (80007,80008) THEN team_id ELSE author_id_value END,
            'post'||n,'url',now(),now(),
            CASE n WHEN 80003 THEN 'followers' WHEN 80006 THEN 'limited'
                WHEN 80007 THEN 'direct' WHEN 80008 THEN 'limited'
                WHEN 80001 THEN 'public' WHEN 80002 THEN 'public' ELSE 'unlisted' END,
            'word','word' FROM generate_series(80000,80009) n;
        UPDATE fedis.posts SET source_text='secret',content_html='secret' WHERE id>=80006 AND id<=80008;
        INSERT INTO fedis.local_follows VALUES(team_id,author_id_value,true);
        INSERT INTO fedis.post_recipients VALUES(80006,team_id,false),(80005,team_id,true);
        INSERT INTO fedis.interactions(account_id,post_id,kind) VALUES
            (team_id,80002,'bookmark'),(team_id,80002,'favourite'),
            (team_id,80003,'bookmark'),(team_id,80004,'favourite');
        INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
            audience,content_html,boost_of_id)
        VALUES(81000,team_id,'boost','url',now(),now(),'public','',80000);
        INSERT INTO fedis.polls(post_id,options,multiple,hidden,expires_at,counts)
        VALUES(80009,ARRAY['a','b'],false,false,now(),ARRAY[0,0]);
        INSERT INTO fedis.ballots SELECT id,team_id,ARRAY[0] FROM fedis.polls;
    END $$;").execute(&mut admin).await?;
    let pool = sqlx::PgPool::connect_with(cluster.primary().username("fedis_runtime")).await?;
    let page = async |key: u8, scope: &str, words: &str, amount: i32, offset: i32| {
        sqlx::query_scalar::<_, i64>(
            "SELECT (payload::json->>'id')::bigint FROM fedis.search_page($1,$2,$3,$4,$5)",
        )
        .bind(Sha256::digest(format!("{key:064x}")).as_slice())
        .bind(scope)
        .bind(words)
        .bind(amount)
        .bind(offset)
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    assert_eq!(page(1, "public", "word", 40, 0).await, [80002, 80001]);
    assert_eq!(
        page(1, "library", "word", 40, 0).await,
        [80009, 80005, 80004, 80003, 80002, 80000]
    );
    assert_eq!(
        page(1, "both", "word", 40, 0).await,
        [80009, 80005, 80004, 80003, 80002, 80001, 80000]
    );
    assert_eq!(page(1, "library", "secret", 40, 0).await, [80008, 80007]);
    assert!(page(2, "both", "secret", 40, 0).await.is_empty());
    assert_eq!(page(2, "library", "", 1, 0).await, [80005]);
    assert!(page(2, "library", "", 1, 1).await.is_empty());
    for key in [0, 3] {
        assert!(page(key, "both", "word", 40, 0).await.is_empty());
    }
    sqlx::raw_sql(
        "DELETE FROM fedis.local_follows;
        DELETE FROM fedis.interactions WHERE kind='favourite';
        UPDATE fedis.posts SET deleted_at=now(),version=version+1,url=NULL,published_at=NULL,
            received_at=NULL,content_html=NULL,spoiler_text=NULL,sensitive=NULL,audience=NULL WHERE id=81000;
        DELETE FROM fedis.ballots;
        UPDATE fedis.accounts SET indexable=false;",
    )
    .execute(&mut admin)
    .await?;
    assert_eq!(page(1, "both", "word", 40, 0).await, [80005, 80002]);
    sqlx::query("INSERT INTO fedis.local_blocks VALUES($1,$2)")
        .bind(author)
        .bind(team)
        .execute(&mut admin)
        .await?;
    assert!(page(1, "both", "word", 40, 0).await.is_empty());
    Ok(())
}

fn assert_search_account(account: &serde_json::Value) {
    for field in [
        "id",
        "username",
        "acct",
        "url",
        "display_name",
        "avatar",
        "avatar_static",
        "header",
        "header_static",
        "note",
    ] {
        assert!(account[field].is_string(), "{field}");
    }
    let id = account["id"].as_str().unwrap().parse::<i64>().unwrap();
    let created = time::OffsetDateTime::parse(
        account["created_at"].as_str().unwrap(),
        &time::format_description::well_known::Rfc3339,
    )
    .unwrap();
    assert_eq!(
        created.unix_timestamp_nanos() / 1_000_000,
        i128::from(id >> 16)
    );
    for field in ["fields", "emojis"] {
        assert!(account[field].is_array(), "{field}");
    }
    assert!(account.get("source").is_none());
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn directory_search() -> Result<(), sqlx::Error> {
    use serde_json::json;
    use status_http::send;
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut admin, [alice, bob, _]) = local_accounts().await;
    grant(&mut admin, alice, 1, "write").await;
    grant(&mut admin, bob, 2, "write").await;
    grant(&mut admin, alice, 3, "read").await;
    grant(&mut admin, alice, 4, "read:accounts").await;
    let lookup =
        |q: &str, key, code| feed(&format!("/api/v1/accounts/lookup?acct={q}"), key, code).1;
    let search = |q: &str, key, code| feed(&format!("/api/v1/accounts/search?q={q}"), key, code).1;
    sqlx::raw_sql("UPDATE fedis.accounts SET display_name='Bob Café',bio='A musician' WHERE username='alice';
        UPDATE fedis.accounts SET display_name='Bob',bio='A musician',discoverable=true WHERE username='carol';
        SELECT fedis.cache_actor('https://peer.test/users/bob','Bob','peer.test','k','p','i',NULL)").execute(&mut admin).await?;
    assert_eq!(lookup("@BOB@One.test", 0, 200)["id"], bob.to_string());
    let remote = lookup("bob@peer.test", 4, 200);
    assert_eq!(remote["username"], "Bob");
    assert_search_account(&remote);
    let combined = feed("/api/v2/search?q=%40bob%40peer.test&type=accounts", 3, 200).1;
    assert_eq!(combined["accounts"], json!([remote]));
    lookup("bo", 0, 404);
    lookup("bob", 1, 403);
    search("bob", 0, 401);
    search("bob", 1, 403);
    search("bob@peer.test&resolve=true", 0, 401);
    search("bob@peer.test&resolve=true", 1, 403);
    search("bob&resolve=invalid", 3, 400);
    assert_eq!(search("bob@peer.test&resolve=false", 4, 200)[0], remote);
    search("bob&offset=1001", 3, 400);
    search("bob&limit=0", 3, 400);
    assert_eq!(search("BOB&limit=1", 4, 200)[0]["username"], "bob");
    assert_eq!(
        search("bob&limit=1&offset=1", 3, 200)[0]["username"],
        "alice"
    );
    assert_eq!(search("bob+cafe%CC%81", 3, 200)[0]["username"], "alice");
    assert_eq!(search("musician", 3, 200).as_array().unwrap().len(), 1);
    assert_eq!(
        search("bob@pe&resolve=true", 3, 200)[0]["acct"],
        "bob@peer.test"
    );
    assert_eq!(search("bob&following=true", 3, 200), json!([]));
    send(&format!("/api/v1/accounts/{bob}/follow"), 1, "", "follow");
    assert_eq!(search("bo&following=true", 3, 200)[0]["username"], "bob");

    let pool = sqlx::PgPool::connect_with(cluster.primary().username("fedis_runtime")).await?;
    let tags = |key: Option<i32>, reviewed, offset: i32| {
        sqlx::query_scalar::<_,String>(
        "SELECT * FROM fedis.tag_page(sha256(lpad(to_hex($1::int),64,'0')::bytea),'#CAFÉ',$2,40,$3)")
        .bind(key).bind(reviewed).bind(offset).fetch_all(&pool)
    };
    send(
        "/api/v1/statuses",
        2,
        "status=%23Caf%C3%A9s+%23Caf%C3%A9&visibility=public",
        "public",
    );
    assert_eq!(tags(None, false, 0).await?, ["café", "cafés"]);
    send(
        "/api/v1/statuses",
        2,
        "status=%23Caf%C3%A9a+%23Caf%C3%A9s&visibility=private",
        "secret",
    );
    assert_eq!(tags(None, false, 0).await?, ["café", "cafés"]);
    assert_eq!(tags(Some(3), false, 1).await?, ["cafés"]);
    assert!(tags(Some(4), false, 0).await?.is_empty());
    assert!(tags(None, true, 0).await?.is_empty());
    sqlx::query("INSERT INTO fedis.tag_reviews VALUES ('café',false),('cafés',true)")
        .execute(&mut admin)
        .await?;
    assert_eq!(tags(None, true, 0).await?, ["cafés"]);
    assert_eq!(tags(None, false, 0).await?, ["cafés"]);
    send(&format!("/api/v1/accounts/{alice}/block"), 2, "", "block");
    lookup("bob", 3, 404);
    assert_eq!(search("bob&limit=1", 3, 200)[0]["username"], "alice");
    assert!(tags(Some(3), false, 0).await?.is_empty());
    assert_eq!(tags(None, false, 0).await?, ["cafés"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn combined_search() -> Result<(), sqlx::Error> {
    use serde_json::json;
    use status_http::send;
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut admin, [alice, bob, _]) = local_accounts().await;
    grant(&mut admin, bob, 1, "write").await;
    grant(&mut admin, alice, 2, "read:search").await;
    grant(&mut admin, alice, 3, "read:accounts").await;
    grant(&mut admin, bob, 4, "read").await;
    sqlx::query("UPDATE fedis.accounts SET indexable=true WHERE username='bob'")
        .execute(&mut admin)
        .await?;
    let search = |q: &str, key, code| feed(&format!("/api/v2/search?q={q}"), key, code).1;
    search("bob&offset=0", 0, 401);
    search("bob&resolve=true", 0, 401);
    search("bob", 3, 403);
    search("bob", 99, 401);
    search("bob&type=unknown", 2, 400);
    search("bob&limit=0", 2, 400);
    search("bob&offset=1001", 2, 400);
    search("bob&type=statuses&q=bob", 2, 400);
    feed("/api/v1/accounts/search?q=bob", 2, 403);
    let mut ids = vec![];
    for (key, text) in [
        ("older", "Häuser 東京駅 🌍 foo-bar #Bob"),
        ("newer", "Häuser 東京 🌍 foo-bar #Bob"),
    ] {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("status", text)
            .append_pair("visibility", "public")
            .finish();
        ids.push(send("/api/v1/statuses", 1, &body, key)["id"].clone());
    }
    let anon = search("bob", 0, 200);
    assert_eq!(anon["accounts"][0]["id"], bob.to_string());
    assert_search_account(&anon["accounts"][0]);
    assert_eq!(anon["hashtags"][0]["name"], "bob");
    assert_eq!(anon["statuses"], json!([]));
    let results = |q: &str| {
        search(q, 2, 200)["statuses"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].clone())
            .collect::<Vec<_>>()
    };
    // Clients look up pasted addresses this way. Mastodon for Android asks for
    // any type, Elk's search as well.
    drop(server);
    let _server = wait_for_server(configured(
        &cluster.address(5432),
        "one.test",
        "serve",
        &[("FEDIS_ACTOR_KEY", &"ab".repeat(32))],
    ));
    let id = ids[0].as_str().unwrap();
    let page = format!("https://one.test/@bob/{id}");
    for address in [&page, &format!("https://one.test/users/bob/statuses/{id}")] {
        let found = search(&format!("{address}&resolve=true"), 2, 200);
        assert_eq!(found["statuses"].as_array().unwrap().len(), 1);
        assert_eq!(found["statuses"][0]["id"], ids[0]);
        assert_eq!(found["statuses"][0]["url"], page);
        assert_eq!(found["accounts"], json!([]));
        let found = search(&format!("{address}&resolve=true&type=accounts"), 2, 200);
        assert_eq!(found["statuses"], json!([]));
    }
    for address in ["https://one.test/@bob/1", "https://one.test/@bob/70001"] {
        let found = search(&format!("{address}&resolve=true"), 2, 200);
        assert_eq!(found["statuses"], json!([]), "{address}");
    }
    for address in ["https://one.test/@bob", "https://one.test/users/bob"] {
        let found = search(&format!("{address}&resolve=true&type=accounts"), 2, 200);
        assert_eq!(found["accounts"][0]["id"], bob.to_string());
        let path = format!("/api/v1/accounts/search?q={address}&resolve=true");
        assert_eq!(feed(&path, 3, 200).1[0]["id"], bob.to_string());
    }
    for (query, expected) in [
        ("Häuser", vec![ids[1].clone(), ids[0].clone()]),
        ("Haus", vec![]),
        ("Hauser", vec![]),
        ("東京", vec![ids[1].clone()]),
        ("🌍", vec![ids[1].clone(), ids[0].clone()]),
        ("foo-bar", vec![ids[1].clone(), ids[0].clone()]),
    ] {
        let q = url::form_urlencoded::byte_serialize(query.as_bytes()).collect::<String>();
        assert_eq!(results(&q), expected, "{query}");
    }
    assert_eq!(
        results("%23Bob+from:bob+-is:reply+in:public&type=statuses&offset=1"),
        [ids[0].clone()]
    );
    assert_eq!(results("foo-bar&offset=1").len(), 2);
    assert!(results(&format!("foo-bar&account_id={alice}")).is_empty());
    assert!(results(&format!("foo-bar&max_id={}", ids[0].as_str().unwrap())).is_empty());
    assert!(results(&format!("foo-bar&min_id={}", ids[1].as_str().unwrap())).is_empty());
    assert_eq!(
        search("from:me+in:library", 4, 200)["statuses"][0]["id"],
        ids[1]
    );
    assert_eq!(
        search("bob&type=hashtags&exclude_unreviewed=true", 2, 200)["hashtags"],
        json!([])
    );
    sqlx::query("INSERT INTO fedis.mutes(muter,muted) VALUES ($1,$2)")
        .bind(alice)
        .bind(bob)
        .execute(&mut admin)
        .await?;
    // A mute hides posts. The person can still be found.
    let found = search("bob", 2, 200);
    assert_eq!(found["accounts"][0]["id"], bob.to_string());
    for list in ["statuses", "hashtags"] {
        assert_eq!(found[list], json!([]));
    }
    status_http::read(ids[0].as_str().unwrap(), 2, 403);
    sqlx::raw_sql("BEGIN; LOCK TABLE fedis.post_search IN ACCESS EXCLUSIVE MODE")
        .execute(&mut admin)
        .await?;
    let readers = [0, 1]
        .map(|_| std::thread::spawn(|| feed("/api/v2/search?q=foo-bar&type=statuses", 2, 200)));
    tokio::time::timeout(std::time::Duration::from_millis(550),async{
        loop{
            let waiting:i64=sqlx::query_scalar("SELECT count(DISTINCT pid) FROM pg_locks WHERE relation='fedis.post_search'::regclass AND NOT granted").fetch_one(&mut admin).await.unwrap();
            if waiting==2{break}
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }).await.unwrap();
    search("bob", 2, 503);
    feed("/api/v1/accounts/search?q=bob", 3, 503);
    status_http::read(ids[0].as_str().unwrap(), 4, 200);
    sqlx::query("ROLLBACK").execute(&mut admin).await?;
    for reader in readers {
        reader.join().unwrap();
    }
    Ok(())
}

// Wait until every alert has been written or dropped.
async fn drain(db: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
    let start = std::time::Instant::now();
    while sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM fedis.jobs WHERE kind IN
        ('notifications','remote_alert','mention','quote','follow','follow_request','favourite'))",
    )
    .fetch_one(&mut *db)
    .await?
    {
        assert!(start.elapsed() < std::time::Duration::from_secs(20));
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn local_mentions() -> Result<(), sqlx::Error> {
    use serde_json::{Value, json};
    use status_http::{mutate, read, send};
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol]) = local_accounts().await;
    for (account, key) in [(alice, 1), (bob, 2), (carol, 3)] {
        grant(&mut db, account, key, "write").await;
    }
    sqlx::query("UPDATE fedis.user_tokens SET scopes=ARRAY['read','write']")
        .execute(&mut db)
        .await?;
    // Key 4 lets Bob act for Alice without her private mentions.
    grant_editor(&mut db, alice, bob).await?;
    let publish = |key, text: &str, options: &str| {
        send(
            "/api/v1/statuses",
            key,
            &format!("status={text}&visibility={options}"),
            text,
        )
    };
    let edit = |post: &Value, key, text: &str| {
        let id = post["id"].as_str().unwrap();
        mutate("PUT", id, key, &format!("status={text}"), &[200]);
        read(id, key, 200)
    };
    let names = |post: &Value| -> Vec<String> {
        let mut names: Vec<_> = post["mentions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|one| one["acct"].as_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    };
    let alerts = |key| -> Vec<Value> {
        feed("/api/v1/notifications?types[]=mention", key, 200)
            .1
            .as_array()
            .unwrap()
            .iter()
            .map(|alert| alert["status"]["id"].clone())
            .collect()
    };

    // A reply reaches the person it names, and only that one.
    let root = publish(1, "root", "public");
    let root = root["id"].as_str().unwrap();
    let hello = publish(2, "@Alice hello", &format!("public&in_reply_to_id={root}"));
    assert_eq!(
        hello["mentions"],
        json!([{"id":alice.to_string(),"username":"alice","acct":"alice","url":"https://one.test/@alice"}])
    );
    assert_eq!(
        publish(2, "@Alice hello", &format!("public&in_reply_to_id={root}")),
        hello
    );
    let silent = publish(2, "silent", &format!("public&in_reply_to_id={root}"));
    assert_eq!(silent["mentions"], json!([]));
    let own = publish(2, "@bob @nobody @alice@peer.test", "unlisted");
    assert_eq!(names(&own), ["bob"]);
    drain(&mut db).await?;
    for key in [1, 4] {
        assert_eq!(alerts(key), [hello["id"].clone()]);
    }
    // Mastodon for Android rejects a page whose accounts lack a field.
    let alert = feed("/api/v1/notifications", 1, 200).1[0].clone();
    assert_eq!(alert["account"], alert["status"]["account"]);
    let groups = feed("/api/v2/notifications", 1, 200).1;
    assert_eq!(groups["accounts"], json!([alert["account"]]));
    let key = groups["notification_groups"][0]["group_key"]
        .as_str()
        .unwrap();
    let senders = feed(&format!("/api/v2/notifications/{key}/accounts"), 1, 200).1;
    assert_eq!(senders, groups["accounts"]);
    assert!(alerts(2).is_empty());

    // Everybody addressed by a private mention is visible, nobody else.
    let secret = publish(2, "to @carol", &format!("direct&recipient_ids[]={alice}"));
    let id = secret["id"].as_str().unwrap();
    assert_eq!(names(&secret), ["alice"]);
    assert_eq!(names(&edit(&secret, 2, "still to @carol")), ["alice"]);
    for key in [3, 4] {
        read(id, key, 404);
    }
    drain(&mut db).await?;
    assert_eq!(alerts(1), [hello["id"].clone()]);
    assert_eq!(
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT recipient_id,sender_id FROM fedis.notifications WHERE filtered"
        )
        .fetch_all(&mut db)
        .await?,
        [(alice, bob)]
    );
    // Whoever Alice has written to may answer.
    let opening = publish(1, "opening", &format!("direct&recipient_ids[]={carol}"));
    let opening = opening["id"].as_str().unwrap();
    let answer = publish(
        3,
        "answer",
        &format!("direct&recipient_ids[]={alice}&in_reply_to_id={opening}"),
    );
    drain(&mut db).await?;
    assert_eq!(alerts(1), [answer["id"].clone(), hello["id"].clone()]);
    assert_eq!(alerts(4), [hello["id"].clone()]);
    // Recipients from before this version were promised silence.
    sqlx::query("UPDATE fedis.post_recipients SET mentioned=false WHERE post_id=$1::text::bigint")
        .bind(opening)
        .execute(&mut db)
        .await?;
    let opening = edit(&json!({"id":opening}), 1, "older");
    assert_eq!(opening["mentions"], json!([]));

    // A name never opens a followers-only post, not even for later.
    send(&format!("/api/v1/accounts/{bob}/follow"), 3, "", "follow");
    let named = publish(2, "@carol @alice", "private");
    drain(&mut db).await?;
    let granted = publish(
        2,
        "@carol again",
        &format!("private&recipient_ids[]={carol}&recipient_ids[]={alice}"),
    );
    for post in [&named, &granted] {
        assert_eq!(names(post), ["carol"]);
        read(post["id"].as_str().unwrap(), 3, 200);
    }
    read(named["id"].as_str().unwrap(), 1, 404);
    drain(&mut db).await?;
    assert_eq!(alerts(3), [granted["id"].clone(), named["id"].clone()]);
    assert_eq!(alerts(1).len(), 2);
    send(&format!("/api/v1/accounts/{bob}/unfollow"), 3, "", "leave");
    read(named["id"].as_str().unwrap(), 3, 404);
    read(granted["id"].as_str().unwrap(), 3, 200);
    assert_eq!(alerts(3), [granted["id"].clone()]);
    let unread = feed("/api/v1/notifications/unread_count", 3, 200).1;
    assert_eq!(unread["count"], 1);
    assert_eq!(names(&edit(&granted, 2, "nobody")), Vec::<String>::new());
    read(granted["id"].as_str().unwrap(), 3, 200);
    for post in [&named, &granted] {
        mutate("DELETE", post["id"].as_str().unwrap(), 2, "", &[200]);
    }
    send(&format!("/api/v1/accounts/{bob}/follow"), 3, "", "return");
    let last = publish(2, "@carol bye", "private");
    drain(&mut db).await?;
    mutate("DELETE", last["id"].as_str().unwrap(), 2, "", &[200]);
    let told: Vec<Vec<i64>> = sqlx::query_scalar(
        "SELECT previous_recipients FROM fedis.live_changes WHERE event='delete' ORDER BY id",
    )
    .fetch_all(&mut db)
    .await?;
    assert_eq!(told, [vec![], vec![alice, carol], vec![carol]]);

    // An edit alerts whoever it adds once. Followers hear about new posts only.
    let post = publish(2, "first", "public");
    drain(&mut db).await?;
    sqlx::query("UPDATE fedis.local_follows SET notify=true")
        .execute(&mut db)
        .await?;
    for (text, expected) in [
        ("hi @alice", vec!["alice"]),
        ("nobody", vec![]),
        ("@ALICE@one.test @alice and @carol", vec!["alice", "carol"]),
    ] {
        assert_eq!(names(&edit(&post, 2, text)), expected);
        drain(&mut db).await?;
        assert_eq!(alerts(1)[0], post["id"]);
    }
    assert_eq!(alerts(3), [post["id"].clone()]);
    let kinds: Vec<(i64, String)> = sqlx::query_as(
        "SELECT recipient_id,kind FROM fedis.notifications WHERE post_id=$1::text::bigint ORDER BY 1",
    )
    .bind(post["id"].as_str().unwrap())
    .fetch_all(&mut db)
    .await?;
    assert_eq!(
        kinds,
        [(alice, "mention".into()), (carol, "mention".into())]
    );

    // Blocks count in both directions, also for readers of an older post.
    send(&format!("/api/v1/accounts/{carol}/block"), 1, "", "block");
    let post = post["id"].as_str().unwrap();
    assert_eq!(names(&read(post, 1, 200)), ["alice"]);
    assert_eq!(names(&read(post, 0, 200)), ["alice", "carol"]);
    assert_eq!(names(&publish(1, "@carol @bob", "public")), ["bob"]);
    assert_eq!(names(&publish(3, "@alice @bob", "public")), ["bob"]);
    sqlx::query("UPDATE fedis.accounts SET suspended=true WHERE id=$1")
        .bind(carol)
        .execute(&mut db)
        .await?;
    assert_eq!(names(&read(post, 0, 200)), ["alice"]);
    assert_eq!(
        names(&publish(2, "gone @carol", "public")),
        Vec::<String>::new()
    );
    // Nothing waits in the table for an unblock or the end of a suspension.
    let kept: Vec<i64> = sqlx::query_scalar(
        "SELECT r.account_id FROM fedis.post_recipients r JOIN fedis.posts p ON p.id=r.post_id
         WHERE p.source_text IN ('@carol @bob','@alice @bob','gone @carol')",
    )
    .fetch_all(&mut db)
    .await?;
    assert_eq!(kept, [bob, bob]);
    let before = alerts(1).len();

    // One version names at most 16 people.
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids SELECT i,'https://one.test/users/f'||i FROM generate_series(70000,70016) i;
        INSERT INTO fedis.accounts(id,kind,username) SELECT i,'local','f'||i FROM generate_series(70000,70016) i;",
    )
    .execute(&mut db)
    .await?;
    let crowd: Vec<_> = (70000..=70016).map(|i| format!("@f{i}")).collect();
    assert_eq!(names(&publish(2, &crowd.join(" "), "public")).len(), 16);
    drain(&mut db).await?;
    assert_eq!(alerts(1).len(), before);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM fedis.notifications WHERE recipient_id>=70000 AND recipient_id<=70016"
        )
        .fetch_one(&mut db)
        .await?,
        16
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn direct_posts_from_other_clients() -> Result<(), sqlx::Error> {
    use serde_json::{Value, json};
    use status_http::{mutate, read};
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol]) = local_accounts().await;
    for (account, key) in [(alice, 1), (bob, 2), (carol, 3)] {
        grant(&mut db, account, key, "write").await;
    }
    sqlx::query("UPDATE fedis.user_tokens SET scopes=ARRAY['read','write']")
        .execute(&mut db)
        .await?;
    let post = |key: u8, retry: &str, body: &Value, status: u16| -> Value {
        let answer = post_with_headers(
            "/api/v1/statuses",
            "application/json",
            &body.to_string(),
            &format!("Authorization: Bearer {key:064x}\r\nIdempotency-Key: {retry}\r\n"),
        );
        assert!(
            answer.starts_with(&format!("HTTP/1.1 {status} ")),
            "{answer}"
        );
        serde_json::from_str(answer.split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    // Neither client knows recipient_ids.
    let elk = |text: &str| {
        json!({"status":text,"quote_approval_policy":"public","visibility":"direct",
            "sensitive":false,"spoiler_text":"","language":"en","media_ids":[]})
    };
    let android = |text: &str, parent: &Value| {
        json!({"status":text,"in_reply_to_id":parent,"sensitive":false,"visibility":"direct",
            "language":"en","quote_approval_policy":"nobody"})
    };
    let names = |post: &Value| -> Vec<String> {
        let list = post["mentions"].as_array().unwrap();
        list.iter()
            .map(|one| one["acct"].as_str().unwrap().to_owned())
            .collect()
    };

    let question = post(1, "question", &elk("@Bob coffee?"), 200);
    let id = question["id"].as_str().unwrap();
    assert_eq!(question["visibility"], "direct");
    assert_eq!(names(&question), ["bob"]);
    assert_eq!(post(1, "question", &elk("@Bob coffee?"), 200), question);
    read(id, 2, 200);
    for key in [0, 3] {
        read(id, key, 404);
    }
    // Bob asks Carol to join. She can read his answer, but not the question.
    let answer = post(
        2,
        "answer",
        &android("@alice @carol@one.test yes", &question["id"]),
        200,
    );
    let reply = answer["id"].as_str().unwrap();
    assert_eq!(answer["in_reply_to_id"], question["id"]);
    assert_eq!(names(&answer), ["alice", "carol"]);
    assert_eq!(read(reply, 3, 200)["in_reply_to_id"], Value::Null);
    read(id, 3, 404);
    drain(&mut db).await?;
    // The jobs of both posts may finish in either order.
    let told: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT recipient_id,sender_id FROM fedis.notifications WHERE kind='mention'
         ORDER BY recipient_id",
    )
    .fetch_all(&mut db)
    .await?;
    assert_eq!(told, [(alice, bob), (bob, alice), (carol, bob)]);

    // An edit changes neither the people nor their access. Keep the worker away
    // from the post that is deleted right after its edit (M12-11a).
    defer_home(&mut db).await;
    mutate("PUT", reply, 2, "status=@alice+only", &[200]);
    assert_eq!(names(&read(reply, 3, 200)), ["alice", "carol"]);
    mutate("PUT", id, 1, "status=now+with+@carol", &[200]);
    read(id, 3, 404);
    mutate("DELETE", reply, 2, "", &[200]);
    read(reply, 3, 404);

    // Nothing is sent as long as one name is unknown. The key stays free.
    for text in [
        "@bob and @boob",
        "@bob and @bob@peer.test",
        "nobody",
        "@alice",
    ] {
        let refused = post(1, "typo", &elk(text), 422);
        assert_eq!(
            refused["error"],
            "A private mention must name people this server can find. Nothing was sent."
        );
    }
    let fixed = post(1, "typo", &elk("@bob and @carol"), 200);
    assert_eq!(names(&fixed), ["bob", "carol"]);
    // Other audiences keep treating names as text.
    for audience in ["public", "private"] {
        let mut draft = elk("@bob and @boob");
        draft["visibility"] = json!(audience);
        let open = post(1, audience, &draft, 200);
        let expected: &[&str] = if audience == "public" { &["bob"] } else { &[] };
        assert_eq!(names(&open), expected);
        read(
            open["id"].as_str().unwrap(),
            2,
            if audience == "public" { 200 } else { 404 },
        );
    }
    // A block is refused without a reason.
    sqlx::query("INSERT INTO fedis.local_blocks(blocker,blocked) VALUES($1,$2)")
        .bind(bob)
        .bind(alice)
        .execute(&mut db)
        .await?;
    let refused = post(1, "blocked", &elk("@bob and @carol"), 422);
    assert_eq!(refused["error"], "Unprocessable Entity");
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM fedis.posts WHERE author_id=$1")
        .bind(alice)
        .fetch_one(&mut db)
        .await?;
    assert_eq!(kept, 4);
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn account_inbox() -> Result<(), sqlx::Error> {
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut db, [alice, bob, carol]) = local_accounts().await;
    sqlx::raw_sql("
        INSERT INTO fedis.account_ids SELECT i,'https://one.test/users/f'||i FROM generate_series(70000,70066) i;
        INSERT INTO fedis.accounts(id,kind,username) SELECT i,'local','f'||i FROM generate_series(70000,70066) i;
    ").execute(&mut db).await?;
    let mut tx = sqlx::Connection::begin(&mut db).await?;
    sqlx::query(
        "INSERT INTO fedis.local_follows(follower,followed,active,notify)
            SELECT i,$1,true,true FROM generate_series(70000,70066) i
            UNION ALL VALUES ($2,$1,true,true),($3,$1,true,false)",
    )
    .bind(alice)
    .bind(bob)
    .bind(carol)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO fedis.local_blocks VALUES(70001,$1)")
        .bind(alice)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let mut tx = sqlx::Connection::begin(&mut db).await?;
    sqlx::query(
        "INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
            audience,source_text,content_html)
            VALUES(80000,$1,'post','url',now(),now(),'public','word','word'),
                  (80001,$2,'citation','url',now(),now(),'public','quote','quote')",
    )
    .bind(alice)
    .bind(bob)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO fedis.post_recipients(post_id,account_id,mentioned) VALUES(80000,$1,true),(80000,$2,false)")
        .bind(bob).bind(carol).execute(&mut *tx).await?;
    sqlx::raw_sql(
        "SELECT fedis.enqueue('notifications',fedis.record_post_event(80000));
        INSERT INTO fedis.post_quotes VALUES(80001,'post',80000,'approval','accepted');",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO fedis.interactions(account_id,post_id,kind) VALUES
            ($1,80000,'favourite'),($2,80000,'bookmark'),($3,80000,'favourite')",
    )
    .bind(bob)
    .bind(carol)
    .bind(alice)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    grant(&mut db, carol, 3, "write").await;
    sqlx::query("UPDATE fedis.user_tokens SET scopes=ARRAY['read','write']")
        .execute(&mut db)
        .await?;
    status_http::mutate("POST", "80000/reblog", 3, "", &[200]);
    drain(&mut db).await?;
    let inbox = || {
        sqlx::query_as::<_, (String, i64)>(
            "SELECT kind,count(*) FROM fedis.notifications GROUP BY kind ORDER BY kind",
        )
    };
    assert_eq!(
        inbox().fetch_all(&mut db).await?,
        [
            ("favourite".into(), 1),
            ("follow".into(), 68),
            ("mention".into(), 1),
            ("quote".into(), 1),
            ("reblog".into(), 1),
            ("status".into(), 66)
        ]
    );
    // A concurrent delete owns the post before cancelling its jobs.
    // The worker must release the job immediately, without a lock cycle.
    let mut locker =
        <sqlx::PgConnection as sqlx::Connection>::connect_with(&cluster.primary()).await?;
    let mut deleting = sqlx::Connection::begin(&mut locker).await?;
    sqlx::query("SELECT id FROM fedis.posts WHERE id=80000 FOR UPDATE")
        .execute(&mut *deleting)
        .await?;
    let mut retry = sqlx::Connection::begin(&mut db).await?;
    sqlx::query(
        "SELECT fedis.enqueue('notifications',id) FROM fedis.post_events WHERE post_id=80000",
    )
    .execute(&mut *retry)
    .await?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT fedis.notification_batch(job_id,generation)
        FROM fedis.claim_jobs('notifications',1)"
        )
        .fetch_one(&mut *retry)
        .await?
    );
    retry.rollback().await?;
    deleting.rollback().await?;
    let favourite = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT source_event_id FROM fedis.notifications WHERE kind='favourite'",
        )
    };
    let first = favourite().fetch_one(&mut db).await?;
    sqlx::query("SELECT fedis.enqueue('favourite',$1)")
        .bind(first)
        .execute(&mut db)
        .await?;
    drain(&mut db).await?;
    assert_eq!(favourite().fetch_all(&mut db).await?, [first]);
    status_http::mutate("POST", "80000/unreblog", 3, "", &[200]);
    sqlx::query("UPDATE fedis.post_quotes SET state='revoked',authorization_uri=NULL")
        .execute(&mut db)
        .await?;
    sqlx::query("DELETE FROM fedis.interactions WHERE id=$1")
        .bind(first)
        .execute(&mut db)
        .await?;
    sqlx::query("SELECT fedis.enqueue('favourite',$1)")
        .bind(first)
        .execute(&mut db)
        .await?;
    sqlx::query(
        "INSERT INTO fedis.interactions(account_id,post_id,kind) VALUES($1,80000,'favourite')",
    )
    .bind(bob)
    .execute(&mut db)
    .await?;
    drain(&mut db).await?;
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM fedis.notifications WHERE kind IN ('quote','reblog'))"
        )
        .fetch_one(&mut db)
        .await?
    );
    status_http::mutate("POST", "80000/reblog", 3, "", &[200]);
    let fresh = favourite().fetch_all(&mut db).await?;
    assert_eq!(fresh.len(), 1);
    assert_ne!(fresh[0], first);
    grant(&mut db, alice, 1, "write").await;
    sqlx::query("SELECT fedis.delete_status(80000,token_digest) FROM fedis.user_tokens WHERE scopes=ARRAY['write']")
        .execute(&mut db)
        .await?;
    drain(&mut db).await?;
    assert_eq!(inbox().fetch_all(&mut db).await?, [("follow".into(), 68)]);

    // A later personal delivery adds a mention after follower fan-out.
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids VALUES (71000,'https://two.test/author');
        INSERT INTO fedis.accounts(id,kind,username) VALUES(71000,'remote','author');
        INSERT INTO fedis.local_follows(follower,followed,active,notify)
            VALUES(70000,71000,true,true);",
    )
    .execute(&mut db)
    .await?;
    sqlx::query("INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,audience,content_html)
            VALUES(81000,71000,'remote','url',now(),now(),'public','text')")
        .execute(&mut db).await?;
    drain(&mut db).await?;
    let alerts = || {
        sqlx::query_as::<_, (i64, String)>(
            "SELECT id,kind FROM fedis.notifications
        WHERE recipient_id=70000 AND post_id=81000",
        )
    };
    let (id, kind) = alerts().fetch_one(&mut db).await?;
    assert_eq!(kind, "status");
    sqlx::query(
        "INSERT INTO fedis.post_recipients(post_id,account_id,mentioned) VALUES(81000,70000,true)",
    )
    .execute(&mut db)
    .await?;
    drain(&mut db).await?;
    assert_eq!(alerts().fetch_all(&mut db).await?, [(id, "mention".into())]);
    sqlx::query("SELECT fedis.enqueue('mention',mention_event) FROM fedis.post_recipients WHERE post_id=81000")
        .execute(&mut db).await?;
    drain(&mut db).await?;
    assert_eq!(alerts().fetch_all(&mut db).await?, [(id, "mention".into())]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn notification_requests() -> Result<(), sqlx::Error> {
    use relationships::act;
    use serde_json::json;
    use sha2::{Digest, Sha256};
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut db, [alice, bob, carol]) = local_accounts().await;
    grant(&mut db, alice, 1, "write").await;
    grant(&mut db, bob, 2, "write").await;
    let key = |i: u8| Sha256::digest(format!("{i:064x}")).to_vec();
    sqlx::query("WITH member AS (
        INSERT INTO fedis.account_memberships(account_id,user_id,role)
        SELECT $1,user_id,'editor' FROM fedis.account_memberships WHERE account_id=$2 RETURNING id)
        INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
        SELECT $3,$4,m.id,a.id,a.grant_generation,'https://a.test/end',ARRAY['read']
        FROM member m JOIN fedis.oauth_applications a ON a.id>0")
        .bind(alice).bind(bob).bind(key(3)).bind(vec![3u8;32]).execute(&mut db).await?;
    sqlx::query("UPDATE fedis.user_tokens SET scopes=ARRAY['read','write']")
        .execute(&mut db)
        .await?;
    let policy = |i| {
        let body = json!({"for_not_following":"filter","for_bots":"drop"}).to_string();
        let headers = format!("Authorization: Bearer {i:064x}\r\n");
        let path = "/api/v2/notifications/policy";
        let answer = request_with_body("PATCH", path, "application/json", &body, &headers);
        assert!(answer.starts_with("HTTP/1.1 403") || answer.contains(r#""for_bots":"drop""#));
        answer[9..12].to_owned()
    };
    assert_eq!(policy(3), "403");
    assert_eq!(policy(1), "200");
    // A follow request is actionable via the follow API even when its
    // notification is filtered. Only mentions and quotes open inbox requests.
    let mut follow = sqlx::Connection::begin(&mut db).await?;
    sqlx::query(
        "WITH edge AS (INSERT INTO fedis.local_follows(follower,followed,active)
        VALUES($1,$2,false) RETURNING notification_event)
        SELECT fedis.add_alert($2,$1,'follow_request',notification_event,NULL) FROM edge",
    )
    .bind(carol)
    .bind(alice)
    .execute(&mut *follow)
    .await?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT n.filtered FROM fedis.notifications n
        JOIN fedis.local_follows f ON f.notification_event=n.source_event_id
        WHERE n.kind='follow_request' AND NOT f.active"
        )
        .fetch_one(&mut *follow)
        .await?
    );
    follow.commit().await?;
    let requests = |i| {
        let page = feed("/api/v1/notifications/requests", i, 200).1;
        let one = |r: &serde_json::Value| {
            [&r["account"]["username"], &r["notifications_count"]]
                .map(|v| v.as_str().unwrap().to_owned())
        };
        page.as_array().unwrap().iter().map(one).collect::<Vec<_>>()
    };
    let waiting = |count: &str| vec![["carol".to_owned(), count.to_owned()]];
    assert!(requests(1).is_empty());
    sqlx::query("DELETE FROM fedis.local_follows")
        .execute(&mut db)
        .await?;
    sqlx::query("INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
            audience,source_text,content_html)
            SELECT i,$1,'post'||i,'url',now(),now(),CASE WHEN i=80000 THEN 'public' ELSE 'direct' END,'word','word'
            FROM generate_series(80000,80069) i").bind(carol).execute(&mut db).await?;
    sqlx::query(
        "INSERT INTO fedis.post_recipients(post_id,account_id,mentioned)
            SELECT id,$1,true FROM fedis.posts UNION ALL SELECT id,$2,true FROM fedis.posts",
    )
    .bind(alice)
    .bind(bob)
    .execute(&mut db)
    .await?;
    let alert = |recipient, id: i64| {
        sqlx::query("SELECT fedis.add_alert($1,$2,'mention',$3,$3)")
            .bind(recipient)
            .bind(carol)
            .bind(id)
    };
    sqlx::query("UPDATE fedis.accounts SET bot=true WHERE id=$1")
        .bind(carol)
        .execute(&mut db)
        .await?;
    alert(alice, 80069).execute(&mut db).await?;
    sqlx::query("UPDATE fedis.accounts SET bot=false WHERE id=$1")
        .bind(carol)
        .execute(&mut db)
        .await?;
    alert(alice, 80069).execute(&mut db).await?;
    sqlx::query("SELECT fedis.add_alert($1,$2,'mention',i,i) FROM generate_series(80000,80065) i")
        .bind(alice)
        .bind(carol)
        .execute(&mut db)
        .await?;
    alert(bob, 80001).execute(&mut db).await?;
    assert_eq!(requests(1), waiting("66"));
    assert_eq!(requests(3), waiting("1"));
    let decide = |i, op: &str| {
        let path = "/api/v1/notifications/requests";
        let id = feed(path, i, 200).1[0]["id"].as_str().unwrap().to_owned();
        act(&format!("{path}/{id}/{op}"), "", "", i).0
    };
    assert_eq!(decide(3, "accept"), 403);
    // Management by itself cannot authorize changing hidden rows. Grant
    // replacement is necessary because the override revokes previous tokens.
    sqlx::query(
        "INSERT INTO fedis.membership_permissions
        SELECT id,'manage_notifications',true FROM fedis.account_memberships WHERE role='editor'",
    )
    .execute(&mut db)
    .await?;
    sqlx::query("INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
        SELECT $1,$2,m.id,a.id,a.grant_generation,'https://a.test/end',ARRAY['read','write']
        FROM fedis.account_memberships m JOIN fedis.oauth_applications a ON a.id>0 WHERE m.role='editor'")
        .bind(key(4)).bind(vec![4u8;32]).execute(&mut db).await?;
    assert_eq!(policy(4), "200");
    assert_eq!(decide(4, "accept"), 403);
    assert_eq!(decide(2, "dismiss"), 200);
    alert(bob, 80002).execute(&mut db).await?;
    assert_eq!(requests(2), waiting("1"));
    assert_eq!(requests(1), waiting("66"));

    let mut other =
        <sqlx::PgConnection as sqlx::Connection>::connect_with(&cluster.primary()).await?;
    let mut tx = sqlx::Connection::begin(&mut db).await?;
    let (code,): (i32,) = sqlx::query_as(
        "SELECT code FROM fedis.alert_requests($1,'accept',jsonb_build_object('one',true,'ids',
            (SELECT jsonb_agg(id) FROM fedis.notifications WHERE recipient_id=$2 AND filtered)))",
    )
    .bind(key(1))
    .bind(alice)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(code, 200);
    // Pause the leased merge so that a target can disappear after acceptance.
    sqlx::query(
        "UPDATE fedis.jobs SET run_at=now()+interval '1 day' WHERE kind='notification_decision'",
    )
    .execute(&mut *tx)
    .await?;
    let arrival = alert(alice, 80066).execute(&mut other);
    tokio::pin!(arrival);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut arrival)
            .await
            .is_err()
    );
    tx.commit().await?;
    arrival.await?;
    sqlx::query("DELETE FROM fedis.post_recipients WHERE account_id=$1 AND post_id=80005")
        .bind(alice)
        .execute(&mut db)
        .await?;
    sqlx::query("UPDATE fedis.jobs SET run_at=now() WHERE kind='notification_decision'")
        .execute(&mut db)
        .await?;
    let start = Instant::now();
    while sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM fedis.notification_decisions WHERE completed_at IS NULL)",
    )
    .fetch_one(&mut db)
    .await?
    {
        assert!(start.elapsed() < std::time::Duration::from_secs(15));
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    alert(bob, 80001).execute(&mut db).await?;
    assert_eq!(requests(2), waiting("1"));
    sqlx::query("INSERT INTO fedis.mutes(muter,muted) VALUES($1,$2)")
        .bind(alice)
        .bind(carol)
        .execute(&mut db)
        .await?;
    alert(alice, 80067).execute(&mut db).await?;
    assert_eq!(
        sqlx::query_as::<_, (i64, i64, i64)>(
            "SELECT count(*),count(*) FILTER(WHERE filtered),max(post_id)
        FROM fedis.notifications WHERE recipient_id=$1"
        )
        .bind(alice)
        .fetch_one(&mut db)
        .await?,
        (66, 0, 80066)
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn individual_notifications() -> Result<(), sqlx::Error> {
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use status_http::send;
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol]) = local_accounts().await;
    grant(&mut db, alice, 1, "read:notifications").await;
    grant(&mut db, alice, 2, "write:notifications").await;
    grant(&mut db, alice, 3, "read:statuses").await;
    grant(&mut db, alice, 4, "write:statuses").await;
    sqlx::query("WITH member AS (
        INSERT INTO fedis.account_memberships(account_id,user_id,role)
        SELECT $1,user_id,'editor' FROM fedis.account_memberships WHERE account_id=$2 RETURNING id)
        INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
        SELECT $3,$4,m.id,a.id,a.grant_generation,'https://a.test/end',ARRAY['read','write']
        FROM member m JOIN fedis.oauth_applications a ON a.id>0")
        .bind(alice).bind(bob).bind(Sha256::digest(format!("{:064x}",5)).as_slice()).bind(vec![5u8;32]).execute(&mut db).await?;
    sqlx::query("INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
            audience,source_text,content_html)
            SELECT i,$1,'post'||i,'url',now(),now(),CASE WHEN i=80001 THEN 'direct' ELSE 'public' END,'word','word'
            FROM generate_series(80000,80002) i").bind(carol).execute(&mut db).await?;
    sqlx::query(
        "INSERT INTO fedis.post_recipients(post_id,account_id,mentioned) VALUES(80001,$1,false)",
    )
    .bind(alice)
    .execute(&mut db)
    .await?;
    let alert = |id: i64| {
        sqlx::query("SELECT fedis.add_alert($1,$2,'mention',$3,$3)")
            .bind(alice)
            .bind(carol)
            .bind(id)
    };
    sqlx::query("UPDATE fedis.accounts SET notification_policy=notification_policy - 'for_private_mentions' WHERE id=$1").bind(alice).execute(&mut db).await?;
    alert(80000).execute(&mut db).await?;
    alert(80001).execute(&mut db).await?;
    let path = "/api/v1/notifications";
    let count = "/api/v1/notifications/unread_count";
    let marker = "/api/v1/markers?timeline[]=notifications";
    feed(path, 0, 401);
    feed(path, 2, 403);
    feed(path, 3, 403);
    feed(marker, 1, 403);
    let list = feed(path, 1, 200).1;
    assert_eq!(list[0]["status"]["id"], "80001");
    let hidden = list[0]["id"].as_str().unwrap();
    let grouped = "/api/v2/notifications";
    let restricted = feed(grouped, 5, 200).1;
    assert_eq!(restricted["statuses"].as_array().unwrap().len(), 1);
    assert_eq!(restricted["statuses"][0]["id"], "80000");
    feed(&format!("{grouped}/ungrouped-{hidden}"), 5, 404);
    let visible = list[1]["id"].as_str().unwrap();
    let (links, page) = feed(
        &format!("{path}?types[]=mention&limit=1&supported_types[]=follow"),
        5,
        200,
    );
    assert_eq!(page.as_array().unwrap().len(), 1);
    assert_eq!(page[0]["id"], visible);
    assert!(
        links.contains(&format!("min_id={visible}"))
            && links.contains(&format!("max_id={visible}"))
    );
    assert!(!links.contains(&format!("_id={hidden}")));
    feed(&format!("{path}/{hidden}"), 5, 404);
    assert_eq!(feed(count, 5, 200).1["count"], 1);
    assert_eq!(feed(count, 1, 200).1["count"], 2);
    assert_eq!(
        feed(&format!("{path}?exclude_types[]=mention"), 1, 200).1,
        json!([])
    );
    assert_eq!(
        feed(&format!("{path}?account_id={bob}"), 1, 200).1,
        json!([])
    );
    let mark = send(
        "/api/v1/markers",
        4,
        &format!("notifications[last_read_id]={visible}"),
        "mark",
    );
    assert_eq!(feed(marker, 3, 200).1, mark);
    assert_eq!(feed(count, 1, 200).1["count"], 1);
    let conflict = post_with_headers(
        "/api/v1/markers",
        "application/json",
        r#"{"notifications":{"last_read_id":"0","version":0}}"#,
        &format!("Authorization: Bearer {:064x}\r\n", 4),
    );
    assert!(conflict.starts_with("HTTP/1.1 409 "), "{conflict}");
    sqlx::query("DELETE FROM fedis.post_recipients WHERE post_id=80001")
        .execute(&mut db)
        .await?;
    assert_eq!(feed(count, 1, 200).1["count"], 0);
    feed(&format!("{path}/{hidden}"), 1, 404);
    send(&format!("{path}/clear"), 5, "", "clear");
    assert_eq!(feed(path, 5, 200).1, json!([]));
    assert_eq!(feed(marker, 3, 200).1, mark);
    assert_eq!(feed(&format!("{path}/{visible}"), 1, 200).1, list[1]);
    send(&format!("{path}/{visible}/dismiss"), 2, "", "dismiss");
    assert_eq!(feed(path, 1, 200).1, json!([]));
    alert(80002).execute(&mut db).await?;
    assert_eq!(feed(count, 5, 200).1["count"], 1);
    sqlx::query("UPDATE fedis.notifications SET filtered=true WHERE post_id=80002")
        .execute(&mut db)
        .await?;
    assert_eq!(feed(count, 5, 200).1["count"], 0);
    assert_eq!(
        feed(&format!("{path}?include_filtered=true"), 5, 200).1[0]["filtered"],
        true
    );
    sqlx::query("INSERT INTO fedis.notifications(recipient_id,sender_id,kind,source_event_id,post_id)
        VALUES($1,$2,'favourite',99,80000),($1,$3,'favourite',100,80000),($1,$2,'reblog',80002,80000)")
        .bind(alice).bind(bob).bind(carol).execute(&mut db).await?;
    let page = feed(grouped, 5, 200).1;
    assert_eq!(page["statuses"].as_array().unwrap().len(), 1);
    let favourite = &page["notification_groups"][1];
    assert_eq!(favourite["notifications_count"], 2);
    let lookup = format!("{grouped}/{}", favourite["group_key"].as_str().unwrap());
    send(&format!("{lookup}/dismiss"), 5, "", "dismiss");
    feed(&lookup, 5, 404);
    assert_eq!(
        feed(&lookup, 1, 200).1["notification_groups"][0]["notifications_count"],
        2
    );
    sqlx::query(
        "INSERT INTO fedis.notifications(recipient_id,sender_id,kind,source_event_id,post_id)
        VALUES($1,$2,'favourite',101,80000)",
    )
    .bind(alice)
    .bind(bob)
    .execute(&mut db)
    .await?;
    assert_eq!(
        feed(&lookup, 5, 200).1["notification_groups"][0]["notifications_count"],
        1
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn grouped_notifications() -> Result<(), sqlx::Error> {
    use serde_json::json;
    use status_http::send;
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut db, [alice, bob, carol]) = local_accounts().await;
    grant(&mut db, alice, 1, "read:notifications").await;
    grant(&mut db, alice, 2, "write:notifications").await;
    grant(&mut db, alice, 3, "write:statuses").await;
    let path = "/api/v2/notifications";
    let count = "/api/v2/notifications/unread_count";
    feed(path, 0, 401);
    feed(path, 2, 403);
    feed(&format!("{path}?expand_accounts=no"), 1, 400);
    let insert = |src: i64, event: i64, hour: i32, filtered: bool| {
        sqlx::query_scalar::<_,i64>(
        "INSERT INTO fedis.notifications(recipient_id,sender_id,kind,source_event_id,created_at,filtered)
         VALUES($1,$2,'follow',$3,date_trunc('day',now(),'UTC')-interval '47:01'+$4*interval '1 hour',$5) RETURNING id")
         .bind(alice).bind(src).bind(event).bind(hour).bind(filtered)
    };
    let first = insert(bob, 1, 0, false).fetch_one(&mut db).await?;
    let second = insert(carol, 2, 11, false).fetch_one(&mut db).await?;
    let (links, _) = feed(&format!("{path}?min_id=0"), 1, 200);
    assert!(links.contains(&format!("min_id={second}>")), "{links}");
    assert!(links.contains(&format!("max_id={first}>")), "{links}");
    let (links, _) = feed(path, 1, 200);
    assert!(links.contains(&format!("max_id={first}>")), "{links}");
    let (links, full) = feed(&format!("{path}?min_id=0&limit=1"), 1, 200);
    assert!(links.contains(&format!("min_id={first}>")), "{links}");
    assert_eq!(full["notification_groups"][0]["notifications_count"], 1);
    insert(bob, 3, 12, false).fetch_one(&mut db).await?;
    insert(carol, 4, 12, true).fetch_one(&mut db).await?;
    let (_, page) = feed(
        &format!(
            "{path}?expand_accounts=partial_avatars&max_id={}",
            second + 1
        ),
        1,
        200,
    );
    let group = &page["notification_groups"][0];
    assert_eq!(group["notifications_count"], 2);
    assert_eq!(group["page_min_id"], first.to_string());
    assert_eq!(group["page_max_id"], second.to_string());
    assert_eq!(
        group["sample_account_ids"],
        json!([carol.to_string(), bob.to_string()])
    );
    assert_eq!(page["accounts"][0]["id"], carol.to_string());
    assert_eq!(page["partial_accounts"][0]["id"], bob.to_string());
    assert!(page["partial_accounts"][0].get("username").is_none());
    let key = group["group_key"].as_str().unwrap();
    let lookup = format!("{path}/{key}");
    assert_eq!(
        feed(&lookup, 1, 200).1["notification_groups"][0]["notifications_count"],
        2
    );
    let (links, accounts) = feed(&format!("{lookup}/accounts?limit=1"), 1, 200);
    assert!(links.contains(&format!("{key}/accounts?limit=1&max_id={second}")));
    assert_eq!(accounts[0]["id"], carol.to_string());
    assert_eq!(
        feed(&format!("{lookup}/accounts?max_id={second}"), 1, 200).1[0]["id"],
        bob.to_string()
    );
    let (links, page) = feed(
        &format!("{path}?limit=1&expand_accounts=partial_avatars"),
        1,
        200,
    );
    assert!(links.contains("expand_accounts=partial_avatars"));
    assert_eq!(
        page["notification_groups"][0]["sample_account_ids"],
        json!([bob.to_string()])
    );
    assert_eq!(page["accounts"].as_array().unwrap().len(), 1);
    assert_eq!(feed(count, 1, 200).1["count"], 2);
    assert_eq!(
        feed(&format!("{count}?grouped_types[]=reblog"), 1, 200).1["count"],
        3
    );
    assert_eq!(
        feed(&format!("{count}?include_filtered=true"), 1, 200).1["count"],
        3
    );
    send(&format!("{lookup}/dismiss"), 2, "", "dismiss");
    feed(&lookup, 1, 404);
    assert_eq!(feed(count, 1, 200).1["count"], 1);
    send(
        "/api/v1/markers",
        3,
        &format!("notifications[last_read_id]={}", second + 2),
        "mark",
    );
    assert_eq!(feed(count, 1, 200).1["count"], 0);
    insert(carol, 5, 13, false).fetch_one(&mut db).await?;
    assert_eq!(feed(count, 1, 200).1["count"], 1);
    send(&format!("{path}/clear"), 2, "", "clear");
    let mut other = connect(&cluster.primary()).await.unwrap();
    let add = |src: i64| {
        sqlx::query("SELECT fedis.add_alert($1,$2,'follow',$2::bigint+100,NULL)")
            .bind(alice)
            .bind(src)
    };
    tokio::try_join!(add(bob).execute(&mut db), add(carol).execute(&mut other))?;
    let page = feed(path, 1, 200).1;
    assert_eq!(page["notification_groups"].as_array().unwrap().len(), 1);
    assert_eq!(page["notification_groups"][0]["notifications_count"], 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn live_notifications() -> Result<(), sqlx::Error> {
    use fedis::live::{Change, Channel, Router, Update};
    use futures_util::StreamExt;
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use std::io::{BufRead, BufReader};
    use tokio::time::timeout;
    use tokio_tungstenite::connect_async;

    fn lines(stream: &mut BufReader<TcpStream>) -> String {
        let mut result = String::new();
        loop {
            let mut line = String::new();
            assert!(stream.read_line(&mut line).unwrap() > 0);
            if line.trim().is_empty() {
                return result;
            }
            result.push_str(&line);
        }
    }

    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut db, [alice, bob, carol]) = local_accounts().await;
    let key = |i: u8| -> [u8; 32] { Sha256::digest(format!("{i:064x}")).into() };
    for (i, scope) in [
        (1, "read:notifications"),
        (2, "read:statuses"),
        (3, "write"),
        (4, "read"),
    ] {
        grant(&mut db, alice, i, scope).await;
    }
    sqlx::query("WITH member AS (
        INSERT INTO fedis.account_memberships(account_id,user_id,role)
        SELECT $1,user_id,'editor' FROM fedis.account_memberships WHERE account_id=$2 RETURNING id)
        INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
        SELECT $3,$4,m.id,a.id,a.grant_generation,'https://a.test/end',ARRAY['read']
        FROM member m JOIN fedis.oauth_applications a ON a.id>0")
        .bind(alice).bind(bob).bind(key(5).as_slice()).bind(vec![5u8;32]).execute(&mut db).await?;
    for (path, i) in [("user/notification", 2), ("user", 1)] {
        probe(
            &format!("/api/v1/streaming/{path}?access_token={i:064x}"),
            403,
        );
    }
    let mut streams = vec![];
    for (i, path, channel) in [
        (1, "user/notification", "user:notification"),
        (5, "user", "user"),
        (2, "user", "user"),
        (4, "user", "user"),
    ] {
        let mut socket = TcpStream::connect(HTTP).unwrap();
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        write!(socket,"GET /api/v1/streaming/{path} HTTP/1.0\r\nHost: one.test\r\nAuthorization: Bearer {i:064x}\r\n\r\n").unwrap();
        let mut sse = BufReader::new(socket);
        assert!(lines(&mut sse).contains(" 200 "));
        let (ws, _) = connect_async(format!(
            "ws://{HTTP}/api/v1/streaming?stream={channel}&access_token={i:064x}"
        ))
        .await
        .unwrap();
        streams.push((i, channel, sse, ws));
    }
    sqlx::query("INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
            audience,source_text,content_html)
            SELECT i,$1,'post'||i,'url',now(),now(),CASE WHEN i=80002 THEN 'public' ELSE 'direct' END,'word','<p>https://youtu.be/v?si=x&amp;t=1</p>'
            FROM generate_series(80000,80002) i").bind(carol).execute(&mut db).await?;
    sqlx::query(
        "INSERT INTO fedis.post_recipients(post_id,account_id,mentioned)
            SELECT id,$1,true FROM fedis.posts WHERE audience='direct'",
    )
    .bind(alice)
    .execute(&mut db)
    .await?;
    let alert = |id: i64| {
        sqlx::query("SELECT fedis.add_alert($1,$2,'mention',$3,$3)")
            .bind(alice)
            .bind(carol)
            .bind(id)
    };
    alert(80000).execute(&mut db).await?;
    let request = feed("/api/v1/notifications/requests", 4, 200).1[0]["id"].clone();
    let path = format!(
        "/api/v1/notifications/requests/{}/accept",
        request.as_str().unwrap()
    );
    assert_eq!(relationships::act(&path, "", "", 3).0, 200);
    timeout(LIMIT, async {
        while sqlx::query_scalar::<_, bool>(
            "SELECT completed_at IS NULL FROM fedis.notification_decisions",
        )
        .fetch_one(&mut db)
        .await
        .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    alert(80001).execute(&mut db).await?;
    alert(80002).execute(&mut db).await?;
    // A later home status fences all notification work for the status-only token.
    sqlx::query("INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
        audience,source_text,content_html) VALUES(80003,$1,'last','url',now(),now(),'public','last','last')").bind(alice).execute(&mut db).await?;
    let list = feed("/api/v1/notifications", 1, 200).1;
    assert_eq!(
        list[0]["status"]["content"],
        "<p>https://youtu.be/v?t=1</p>"
    );
    for (i, channel, mut sse, mut ws) in streams {
        let mut expected = vec![];
        if i == 1 || i == 4 {
            expected.push(("notifications_merged", json!(1)));
            expected.push(("notification", list[1].clone()));
        }
        if i != 2 {
            expected.push((
                "notification",
                feed("/api/v1/notifications", i, 200).1[0].clone(),
            ));
        }
        if i != 1 {
            expected.push(("update", Value::Null));
        }
        for (event, data) in expected {
            let record = lines(&mut sse);
            let payload = record
                .strip_prefix(&format!("event: {event}\ndata: "))
                .unwrap_or_else(|| panic!("{record}"))
                .trim();
            let frame = timeout(LIMIT, ws.next()).await.unwrap().unwrap().unwrap();
            let frame: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            assert_eq!(
                frame,
                json!({"stream":[channel],"event":event,"payload":payload})
            );
            let actual: Value = serde_json::from_str(payload).unwrap();
            if event == "update" {
                assert_eq!(actual["id"], "80003");
            } else {
                assert_eq!(actual, data);
            }
        }
    }
    let router = Router::new(
        sqlx::PgPool::connect_with(cluster.primary().username("fedis_runtime")).await?,
        "one.test".into(),
    );
    let (id, writer) = router.connect(key(1)).await?;
    router.subscribe(id, Channel::Notifications).await?;
    router
        .route(Update::Batch(vec![Change {
            target: list[0]["id"].as_str().unwrap().parse().unwrap(),
            recipient_id: Some(alice),
            staff_member_id: None,
            version: 1,
            event: "notification".into(),
        }]))
        .await;
    sqlx::query("DELETE FROM fedis.user_tokens WHERE token_digest=$1")
        .bind(key(1).as_slice())
        .execute(&mut db)
        .await?;
    timeout(LIMIT, writer.run(async |_| panic!("revoked delivery")))
        .await
        .unwrap();
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn notification_clients() -> Result<(), sqlx::Error> {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, _]) = local_accounts().await;
    sqlx::query("UPDATE fedis.oauth_applications SET scopes=array_append(scopes,'push')")
        .execute(&mut db)
        .await?;
    grant(&mut db, alice, 1, "push").await;
    grant(&mut db, alice, 2, "read:notifications").await;
    grant(&mut db, alice, 3, "write").await;
    sqlx::query(
        "UPDATE fedis.user_tokens SET scopes=ARRAY['read','write'] WHERE scopes=ARRAY['write']",
    )
    .execute(&mut db)
    .await?;
    sqlx::query("INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
            audience,source_text,content_html) VALUES(65536,$1,'https://one.test/secret','https://one.test/secret',now(),now(),'direct','private text','private text')")
        .bind(bob).execute(&mut db).await?;
    sqlx::query(
        "INSERT INTO fedis.post_recipients(post_id,account_id,mentioned) VALUES(65536,$1,true)",
    )
    .bind(alice)
    .execute(&mut db)
    .await?;
    sqlx::query("INSERT INTO fedis.notifications(recipient_id,kind,source_event_id,sender_id,post_id)
        SELECT account_id,'mention',mention_event,$1,post_id FROM fedis.post_recipients WHERE post_id=65536")
        .bind(bob).execute(&mut db).await?;
    let payload: serde_json::Value = serde_json::from_str(include_str!(
        "../docs/experiments/notification-mention.json"
    ))
    .unwrap();
    let id = payload["notification_id"].to_string();
    let path = format!("/api/v1/notifications/{id}");
    let auth = |key: u8| format!("Authorization: Bearer {key:064x}\r\n");
    let web = post_with_headers(
        "/api/web/push_subscriptions",
        "application/json",
        r#"{"subscription":{"standard":true}}"#,
        &auth(1),
    );
    assert!(web.starts_with("HTTP/1.1 404 "), "{web}");
    feed(&path, 0, 401);
    feed(&path, 1, 403);
    let detail = feed(&path, 2, 200).1;
    assert_eq!(detail["id"], id);
    assert_eq!(detail["type"], payload["notification_type"]);
    assert_eq!(detail["status"]["id"], "65536");
    assert_eq!(feed("/api/v1/notifications", 2, 200).1[0], detail);
    for query in [
        "",
        "?grouped_types[]=favourite",
        "?types[]=mention&supported_types[]=mention",
    ] {
        let page = feed(&format!("/api/v2/notifications{query}"), 2, 200).1;
        assert_eq!(page["notification_groups"][0]["type"], "mention");
        assert_eq!(page["statuses"][0]["id"], detail["status"]["id"]);
        assert_eq!(page["accounts"][0]["id"], detail["account"]["id"]);
    }
    for (key, code) in [(1, 403), (2, 403), (3, 200)] {
        let result = post_with_headers(
            "/api/v1/statuses/65536/favourite",
            "application/json",
            "{}",
            &auth(key),
        );
        assert!(result.starts_with(&format!("HTTP/1.1 {code} ")), "{result}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn local_reports() -> Result<(), sqlx::Error> {
    use status_http::{mutate, read, send};
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut db, [alice, bob, carol]) = local_accounts().await;
    drop(server);
    let (_root, _server) = serve_with_store(&cluster);
    defer_home(&mut db).await;
    grant(&mut db, alice, 1, "write").await;
    grant(&mut db, bob, 2, "write:reports").await;
    grant(&mut db, bob, 3, "read").await;
    grant(&mut db, carol, 4, "write").await;
    let path = "/api/v1/reports";
    let submit = |key: u8, body: serde_json::Value, status: u16| {
        let response = post_with_headers(
            path,
            "application/json",
            &body.to_string(),
            &format!("Authorization: Bearer {key:064x}\r\n"),
        );
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status} ")),
            "{response}"
        );
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(headers.contains("cache-control: no-store"));
        serde_json::from_str::<serde_json::Value>(body).unwrap()
    };
    use serde_json::json;
    let account = json!({"account_id":alice.to_string()});
    submit(9, account.clone(), 401);
    submit(3, account.clone(), 403);
    let alone = send(
        path,
        4,
        &format!("account_id={alice}&category=spam"),
        "alone",
    );
    assert_eq!(alone["target_account"]["id"], alice.to_string());
    assert_eq!(alone["status_ids"], json!([]));
    assert_eq!(alone["forwarded"], false);
    for field in [
        json!({"comment":"é".repeat(1001)}),
        json!({"rule_ids":["5"]}),
        json!({"category":"invalid"}),
        json!({"forward":true,"forward_to_domains":null}),
        json!({"forward":true,"forward_to_domains":["https://evil.test"]}),
    ] {
        let mut bad = account.clone();
        bad.as_object_mut()
            .unwrap()
            .extend(field.as_object().unwrap().clone());
        submit(2, bad, 422);
    }
    sqlx::query("INSERT INTO fedis.report_rules VALUES(5,2,'example')")
        .execute(&mut db)
        .await?;
    sqlx::query(
        "INSERT INTO fedis.media(account_id,uploader,kind,state)
        SELECT account_id,id,'image','ready' FROM fedis.account_memberships WHERE account_id=$1",
    )
    .bind(alice)
    .execute(&mut db)
    .await?;
    sqlx::query("INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type)
        VALUES('d'||repeat('1',64),1,1,'full',10,'image/png')").execute(&mut db).await?;
    let post = send(
        "/api/v1/statuses",
        1,
        &format!("status=evidence&visibility=direct&recipient_ids[]={bob}&media_ids[]=1"),
        "reported",
    );
    let id = post["id"].as_str().unwrap();
    let report =
        |target: i64, post: &str| json!({"account_id":target.to_string(),"status_ids":[post]});
    let missing = submit(2, report(alice, "99999"), 404);
    assert_eq!(submit(2, report(carol, id), 404), missing);
    assert_eq!(submit(4, report(alice, id), 404), missing);
    let mut valid = report(alice, id);
    valid["rule_ids"] = json!(["5"]);
    valid["comment"] = json!("é".repeat(1000));
    let result = submit(2, valid, 200);
    assert_eq!(result["category"], "violation");
    assert_eq!(result["status_ids"], json!([id]));
    assert!(!result.to_string().contains("evidence"));
    read(id, 2, 403);
    read(id, 3, 200);
    let other = send(
        "/api/v1/statuses",
        1,
        &format!("status=unrelated&visibility=direct&recipient_ids[]={carol}"),
        "other",
    );
    let hidden = other["id"].as_str().unwrap();
    read(hidden, 3, 404);
    assert_eq!(submit(2, report(alice, hidden), 404), missing);
    assert_eq!(
        submit(
            2,
            json!({"account_id":alice.to_string(),"status_ids":[id,hidden]}),
            404
        ),
        missing
    );
    mutate("DELETE", id, 1, "", &[200]);
    read(id, 3, 404);
    assert_eq!(submit(2, report(alice, id), 404), missing);
    sqlx::query("SELECT fedis.retire_media()")
        .execute(&mut db)
        .await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT evidence->>'content' FROM fedis.report_posts")
            .fetch_all(&mut db)
            .await?,
        ["<p>evidence</p>"]
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.media_files")
            .fetch_one(&mut db)
            .await?,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.reports")
            .fetch_one(&mut db)
            .await?,
        2
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT has_table_privilege('fedis_runtime','fedis.report_posts','SELECT')"
        )
        .fetch_one(&mut db)
        .await?
    );
    // A write-only token can report a boost. Preserve both revisions,
    // but return only the supplied status ID.
    grant(&mut db, bob, 6, "write").await;
    sqlx::query(
        "UPDATE fedis.user_tokens SET scopes=ARRAY['read','write']
        WHERE code_digest=$1",
    )
    .bind(vec![6u8; 32])
    .execute(&mut db)
    .await?;
    sqlx::query(
        "INSERT INTO fedis.media(account_id,uploader,kind,state)
        SELECT account_id,id,'image','ready' FROM fedis.account_memberships WHERE account_id=$1",
    )
    .bind(alice)
    .execute(&mut db)
    .await?;
    sqlx::query("INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type)
        VALUES('d'||repeat('2',64),2,1,'full',10,'image/png')").execute(&mut db).await?;
    let original = send(
        "/api/v1/statuses",
        1,
        "status=original&visibility=public&media_ids[]=2",
        "boost",
    );
    let source = original["id"].as_str().unwrap();
    let boost = mutate("POST", &format!("{source}/reblog"), 6, "", &[200]);
    let wrapper = boost["id"].as_str().unwrap();
    let case = submit(4, report(bob, wrapper), 200);
    assert_eq!(case["status_ids"], json!([wrapper]));
    mutate("DELETE", source, 1, "", &[200]);
    sqlx::query("SELECT fedis.retire_media()")
        .execute(&mut db)
        .await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT e.evidence->>'content'
        FROM fedis.report_posts e JOIN fedis.report_media m USING(report_id,post_id)
        JOIN fedis.media_files f ON f.media_id=m.media_id AND f.version=m.file_version
        WHERE e.report_id::text=$1 AND NOT e.selected"
        )
        .bind(case["id"].as_str().unwrap())
        .fetch_all(&mut db)
        .await?,
        ["<p>original</p>"]
    );
    sqlx::query("INSERT INTO fedis.membership_permissions SELECT id,'submit_reports',false FROM fedis.account_memberships WHERE account_id=$1").bind(bob).execute(&mut db).await?;
    grant(&mut db, bob, 5, "write").await;
    submit(5, account, 403);
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn review_report() -> Result<(), sqlx::Error> {
    use status_http::{mutate, read, send};
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol]) = local_accounts().await;
    defer_home(&mut db).await;
    grant(&mut db, alice, 1, "write").await;
    grant(&mut db, bob, 2, "write").await;
    grant(&mut db, carol, 3, "read").await;
    let post = send(
        "/api/v1/statuses",
        1,
        &format!("status=private&visibility=direct&recipient_ids[]={bob}"),
        "post",
    );
    let id = post["id"].as_str().unwrap();
    let report = send(
        "/api/v1/reports",
        2,
        &format!("account_id={alice}&status_ids[]={id}&comment=reason"),
        "case",
    );
    let path = format!("/api/v1/admin/reports/{}", report["id"].as_str().unwrap());
    sqlx::query("UPDATE fedis.oauth_applications SET scopes=scopes||ARRAY['admin:read:reports','admin:write']").execute(&mut db).await?;
    sqlx::query("SELECT fedis.set_staff(user_id,id,ARRAY['read_report','assign_report','resolve_report'],array_fill($1::text,ARRAY[3]))
        FROM fedis.account_memberships WHERE account_id IN ($2,$3)").bind(alice.to_string()).bind(bob).bind(carol).execute(&mut db).await?;
    grant(&mut db, carol, 4, "admin:read:reports").await;
    grant(&mut db, carol, 5, "admin:write").await;
    grant(&mut db, bob, 6, "admin:write").await;
    grant(&mut db, alice, 7, "admin:read:reports").await;
    let get = |suffix: &str, key: u8, status: u16| {
        let mut socket = TcpStream::connect(HTTP).unwrap();
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        write!(socket,"GET {path}{suffix} HTTP/1.1\r\nHost: one.test\r\nAuthorization: Bearer {key:064x}\r\nConnection: close\r\n\r\n").unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status} ")),
            "{response}"
        );
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(headers.contains("cache-control: no-store"));
        serde_json::from_str::<serde_json::Value>(body).unwrap()
    };
    let evidence = format!("/evidence/{id}");
    get(&evidence, 5, 403);
    get(&evidence, 7, 404);
    get("/evidence/999999", 4, 404);
    let case = get("", 4, 200);
    assert_eq!(case["comment"], "reason");
    assert_eq!(case["priority_signals"], serde_json::json!([]));
    for key in ["reporter", "membership_id", "assigned_to", "evidence"] {
        assert!(case.get(key).is_none());
    }
    read(id, 3, 404);
    mutate("DELETE", id, 1, "", &[200]);
    assert_eq!(
        get(&evidence, 4, 200)["evidence"]["content"],
        "<p>private</p>"
    );
    read(id, 3, 404);
    let change = |op: &str, key: u8, revision: i32| {
        let response = post_with_headers(
            &format!("{path}/{op}"),
            "application/json",
            "",
            &format!("Authorization: Bearer {key:064x}\r\nX-Report-Revision: {revision}\r\n"),
        );
        assert!(!response.contains("private"));
        response[9..12].parse::<u16>().unwrap()
    };
    assert_eq!(change("assign_to_self", 5, 1), 200);
    assert_eq!(get("", 4, 200)["assigned_to_self"], true);
    assert_eq!(change("unassign", 5, 2), 200);
    std::thread::scope(|s| {
        let first = s.spawn(|| change("resolve", 5, 3));
        let second = change("resolve", 6, 3);
        let mut codes = [first.join().unwrap(), second];
        codes.sort();
        assert_eq!(codes, [200, 409]);
    });
    sqlx::query("UPDATE fedis.accounts SET suspended=true WHERE id=$1")
        .bind(alice)
        .execute(&mut db)
        .await?;
    sqlx::query("REVOKE INSERT ON fedis.audit_events FROM fedis_migrator")
        .execute(&mut db)
        .await?;
    assert_eq!(change("reopen", 5, 4), 503);
    get(&evidence, 4, 503);
    sqlx::query("GRANT INSERT ON fedis.audit_events TO fedis_migrator")
        .execute(&mut db)
        .await?;
    assert_eq!(change("reopen", 5, 4), 200);
    assert_eq!(change("resolve", 5, 3), 409);
    assert_eq!(get("", 4, 200)["action_taken"], false);
    assert!(sqlx::query_scalar::<_,bool>("SELECT suspended AND hold_until='infinity' FROM fedis.accounts a JOIN fedis.reports r ON r.target=a.id").fetch_one(&mut db).await?);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM fedis.audit_events WHERE case_id IS NOT NULL AND action IN ('resolve','reopen','read_evidence')").fetch_one(&mut db).await?,3);
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn forward_reports() -> Result<(), sqlx::Error> {
    use serde_json::json;
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, _, _]) = local_accounts().await;
    grant(&mut db, alice, 1, "write:reports").await;
    let target: i64 = sqlx::query_scalar(
        "SELECT fedis.cache_actor('https://origin.test/sam','sam','origin.test',
                                 'key','pem','https://origin.test/inbox',NULL)",
    )
    .fetch_one(&mut db)
    .await?;
    sqlx::raw_sql("SELECT fedis.cache_actor('https://peer.test/jo','jo','peer.test',
                                 'key','pem','https://peer.test/inbox',NULL);
    INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,content_html,audience,reply_to_uri)
    SELECT n,account_id,uri,uri,now(),now(),'private evidence',audience,parent
    FROM fedis.remote_actors JOIN (VALUES
    (65536,'jo@peer.test','https://peer.test/root','public',NULL),
    (65537,'sam@origin.test','https://origin.test/reply','public','https://peer.test/root'),
    (65538,'sam@origin.test','https://origin.test/limited','direct','https://peer.test/root'),
    (65539,'sam@origin.test','https://origin.test/other','public',NULL)
    ) AS data(n,address,uri,audience,parent) ON handle=address").execute(&mut db).await?;
    sqlx::query("INSERT INTO fedis.post_recipients VALUES(65538,$1,true)")
        .bind(alice)
        .execute(&mut db)
        .await?;
    let submit = |options: &str| {
        status_http::send(
            "/api/v1/reports",
            1,
            &format!(
                "account_id={target}&status_ids[]=65537&status_ids[]=65538&status_ids[]=65539&comment=confidential{options}"
            ),
            "report",
        )
    };
    assert_eq!(
        submit("&forward_to_domains[]=peer.test")["forwarded"],
        false
    );
    let response = post_with_headers(
        "/api/v1/reports",
        "application/json",
        &json!({"account_id":target.to_string(),"forward":true,"forward_to_domains":[]})
            .to_string(),
        &format!("Authorization: Bearer {:064x}\r\n", 1),
    );
    assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.report_flags")
            .fetch_one(&mut db)
            .await?,
        0
    );
    assert_eq!(submit("&forward=true")["forwarded"], true);
    let origin = deliver(&mut db).await;
    assert_eq!(
        origin,
        json!({"@context":"https://www.w3.org/ns/activitystreams","actor":"https://one.test/actor","id":"https://one.test/actor#flags/1","type":"Flag","object":["https://origin.test/sam","https://origin.test/reply","https://origin.test/limited","https://origin.test/other"],"content":"confidential"})
    );
    let peers = "&forward=true&forward_to_domains[]=PEER.TEST.&forward_to_domains[]=peer.test&forward_to_domains[]=unknown.test";
    assert_eq!(submit(peers)["forwarded"], false);
    let peer = deliver(&mut db).await;
    assert_eq!(
        peer,
        json!({"@context":"https://www.w3.org/ns/activitystreams","actor":"https://one.test/actor","id":"https://one.test/actor#flags/2","type":"Flag","object":["https://origin.test/sam","https://origin.test/reply"]})
    );
    assert_eq!(
        submit(&format!("{peers}&forward_to_domains[]=origin.test"))["forwarded"],
        true
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM fedis.deliveries WHERE outcome='pending'"
        )
        .fetch_one(&mut db)
        .await?,
        2
    );
    sqlx::raw_sql(
        "UPDATE fedis.remote_actors SET inbox='https://peer.test/new' WHERE handle='jo@peer.test';
        DELETE FROM fedis.post_recipients WHERE post_id=65538",
    )
    .execute(&mut db)
    .await?;
    assert!(deliver(&mut db).await.is_null());
    assert!(deliver(&mut db).await.is_null());
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn account_restrictions() -> Result<(), sqlx::Error> {
    use status_http::{read, send};
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut db, [alice, bob, carol]) = local_accounts().await;
    drop(server);
    let (_root, _server) = serve_with_store(&cluster);
    defer_home(&mut db).await;
    grant(&mut db, alice, 1, "write").await;
    grant(&mut db, bob, 2, "write").await;
    grant(&mut db, bob, 3, "read").await;
    grant(&mut db, carol, 4, "read").await;
    sqlx::query("UPDATE fedis.oauth_applications SET scopes=scopes||ARRAY['admin:write']")
        .execute(&mut db)
        .await?;
    sqlx::query("SELECT fedis.set_staff(user_id,id,ARRAY['moderate_account','warn','moderate_account'],ARRAY[$1,$1,$2]::text[])
        FROM fedis.account_memberships WHERE account_id=$3").bind(alice.to_string()).bind(bob.to_string()).bind(carol).execute(&mut db).await?;
    grant(&mut db, carol, 5, "admin:write").await;
    grant(&mut db, bob, 6, "admin:write").await;
    let report = send(
        "/api/v1/reports",
        2,
        &format!("account_id={alice}"),
        "report",
    );
    let case = report["id"].as_str().unwrap();
    let path = format!("/api/v1/admin/accounts/{alice}/action");
    let reject = |target, key: u8, body: &str| {
        let reply = post_with_headers(
            &format!("/api/v1/admin/accounts/{target}/action"),
            "application/x-www-form-urlencoded",
            body,
            &format!("Authorization: Bearer {key:064x}\r\n"),
        );
        assert!(reply.starts_with("HTTP/1.1 404 "), "{reply}");
    };
    reject(alice, 6, "type=silence");
    reject(bob, 5, &format!("type=silence&report_id={case}"));
    send(
        &path,
        5,
        &format!("type=none&report_id={case}&text=warning"),
        "warn",
    );
    sqlx::query("INSERT INTO fedis.local_follows(follower,followed,active) VALUES($1,$2,true)")
        .bind(bob)
        .bind(alice)
        .execute(&mut db)
        .await?;
    sqlx::query(
        "INSERT INTO fedis.media(account_id,uploader,kind,state)
        SELECT account_id,id,'image','ready' FROM fedis.account_memberships WHERE account_id=$1",
    )
    .bind(alice)
    .execute(&mut db)
    .await?;
    sqlx::query("INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type)
        VALUES('d'||repeat('1',64),1,1,'full',10,'image/png')").execute(&mut db).await?;
    let publish = |body: &str, key: &str| {
        send("/api/v1/statuses", 1, body, key)["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let photo = publish("status=image&visibility=public&media_ids[]=1", "photo");
    let plain = publish("status=text&visibility=public", "plain");
    let marked = publish("status=warning&visibility=public&sensitive=true", "marked");
    let timeline = |key| {
        feed("/api/v1/timelines/public", key, 200)
            .1
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(timeline(4), 3);
    let decide = |action: &str| {
        send(&path, 5, &format!("type={action}"), "action")["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let lift = |id: &str| decide(&format!("reverse&decision_id={id}"));
    let first = decide("sensitive");
    let second = decide("sensitive");
    let limit = decide("silence");
    assert_ne!(first, second);
    assert_eq!(lift(&first), first);
    reject(alice, 5, &format!("type=reverse&decision_id={first}"));
    assert_eq!(read(&photo, 4, 200)["sensitive"], true);
    assert_eq!(
        read(&format!("{photo}/history"), 4, 200)[0]["sensitive"],
        true
    );
    // Readers can learn why somebody is hard to find.
    let limited = || feed(&format!("/api/v1/accounts/{alice}"), 4, 200).1["limited"].clone();
    assert_eq!(limited(), true);
    let search = |key| feed("/api/v1/accounts/search?q=alice", key, 200).1;
    assert_eq!(search(3)[0]["id"], alice.to_string());
    assert_eq!(search(4), serde_json::json!([]));
    assert_eq!(read(&plain, 4, 200)["sensitive"], false);
    lift(&second);
    assert_eq!(read(&photo, 4, 200)["sensitive"], false);
    assert_eq!(read(&marked, 4, 200)["sensitive"], true);
    assert_eq!(timeline(3), 3);
    assert_eq!(timeline(4), 0);
    sqlx::query(
        "SELECT fedis.add_alert(dst,$1,'mention',$4,$4) FROM unnest(ARRAY[$2,$3]::bigint[]) dst",
    )
    .bind(alice)
    .bind(bob)
    .bind(carol)
    .bind(photo.parse::<i64>().unwrap())
    .execute(&mut db)
    .await?;
    // Bob follows her. For Carol she is a stranger and waits in a request.
    assert_eq!(
        sqlx::query_as::<_, (i64, bool)>(
            "SELECT recipient_id,filtered FROM fedis.notifications WHERE kind='mention' ORDER BY 1"
        )
        .fetch_all(&mut db)
        .await?,
        [(bob, false), (carol, true)]
    );
    let pending = send(
        &format!("/api/v1/accounts/{carol}/follow"),
        1,
        "",
        "pending",
    );
    assert_eq!(pending["requested"], true);
    lift(&limit);
    assert!(limited().is_null());
    assert_eq!(timeline(4), 3);
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT active FROM fedis.local_follows WHERE follower=$1 AND followed=$2"
        )
        .bind(alice)
        .bind(carol)
        .fetch_one(&mut db)
        .await?
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM fedis.audit_events
        WHERE action='reverse_action' AND old_state->>'active'='true'
        AND new_state->>'active'='false' AND new_state->>'target'=$1"
        )
        .bind(alice.to_string())
        .fetch_one(&mut db)
        .await?,
        3
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn freeze_login() -> Result<(), sqlx::Error> {
    use fedis::live::{Channel, Router};
    use sha2::{Digest, Sha256};
    use status_http::{read, send};
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut db, [alice, bob, carol]) = local_accounts().await;
    let person: i64 =
        sqlx::query_scalar("SELECT user_id FROM fedis.account_memberships WHERE account_id=$1")
            .bind(alice)
            .fetch_one(&mut db)
            .await?;
    grant(&mut db, alice, 1, "write").await;
    grant(&mut db, alice, 2, "read").await;
    grant(&mut db, bob, 3, "read").await;
    let post = send(
        "/api/v1/statuses",
        1,
        "status=published&visibility=public",
        "publish",
    );
    let id = post["id"].as_str().unwrap();
    sqlx::query("UPDATE fedis.oauth_applications SET scopes=scopes||ARRAY['admin:write','push']")
        .execute(&mut db)
        .await?;
    let grant_staff = "SELECT fedis.set_staff(user_id,id,array_fill('moderate_account'::text,ARRAY[cardinality($1::text[])]),$1)
        FROM fedis.account_memberships WHERE account_id=$2";
    sqlx::query(grant_staff)
        .bind(vec![bob.to_string()])
        .bind(carol)
        .execute(&mut db)
        .await?;
    grant(&mut db, carol, 4, "admin:write").await;
    let digest = |key: u8| -> [u8; 32] { Sha256::digest(format!("{key:064x}")).into() };
    sqlx::query("WITH member AS (INSERT INTO fedis.account_memberships(account_id,user_id,role)
        VALUES($1,$2,'editor') RETURNING id)
        INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
        SELECT $3,$4,m.id,a.id,a.grant_generation,'https://a.test/end',ARRAY['read','push']
        FROM member m JOIN fedis.oauth_applications a ON a.id>0")
        .bind(bob).bind(person).bind(digest(5).as_slice()).bind(vec![5u8;32]).execute(&mut db).await?;
    sqlx::query(
        "INSERT INTO fedis.push_subscriptions(token_digest,membership_id,sealed,preferences)
         SELECT $1,membership_id,$2,'{}' FROM fedis.user_tokens WHERE token_digest=$1",
    )
    .bind(digest(5).as_slice())
    .bind(vec![0u8; 41])
    .execute(&mut db)
    .await?;
    sqlx::query("INSERT INTO fedis.browser_sessions VALUES($1,$2,'passkey',now(),now()+interval '1 hour',now()+interval '1 day')")
        .bind(vec![7u8;32]).bind(person).execute(&mut db).await?;
    let path = format!("/api/v1/admin/accounts/{bob}/action");
    let reject = |body: &str, status: u16| {
        let response = post_with_headers(
            &path,
            "application/x-www-form-urlencoded",
            body,
            &format!("Authorization: Bearer {:064x}\r\n", 4),
        );
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status} ")),
            "{response}"
        );
    };
    let request = format!("type=disable&user_id={person}");
    reject("type=disable", 422);
    reject(&request, 404);
    sqlx::query(grant_staff)
        .bind(vec![alice.to_string(), bob.to_string()])
        .bind(carol)
        .execute(&mut db)
        .await?;
    grant(&mut db, carol, 4, "admin:write").await;
    reject(&format!("{request}&confirm_profiles={bob}"), 404);
    let preview = send(&path, 4, &request, "preview");
    assert_eq!(
        preview["profiles"],
        serde_json::json!([alice.to_string(), bob.to_string()])
    );
    let pool = sqlx::PgPool::connect_with(cluster.primary().username("fedis_runtime")).await?;
    let router = Router::new(pool, "one.test".into());
    let (connection, writer) = router.connect(digest(5)).await?;
    router.subscribe(connection, Channel::Home).await?;
    read(id, 2, 200);
    let decision = send(
        &path,
        4,
        &format!("{request}&confirm_profiles={alice},{bob}&text=private"),
        "freeze",
    );
    read(id, 2, 401);
    read(id, 5, 401);
    read(id, 3, 200);
    assert!(router.subscribe(connection, Channel::Home).await.is_err());
    tokio::time::timeout(
        std::time::Duration::from_secs(4),
        writer.run(async |_| panic!("unexpected delivery")),
    )
    .await
    .unwrap();
    assert!(router.connect(digest(2)).await.is_err());
    assert!(router.connect(digest(3)).await.is_ok());
    assert!(sqlx::query_scalar::<_,bool>("SELECT
        (SELECT count(*) FROM fedis.account_memberships WHERE user_id=$1)=2
        AND NOT EXISTS (SELECT FROM fedis.user_tokens JOIN fedis.account_memberships m ON m.id=membership_id WHERE m.user_id=$1)
        AND NOT EXISTS (SELECT FROM fedis.browser_sessions WHERE user_id=$1)
        AND NOT EXISTS (SELECT FROM fedis.push_subscriptions)
        AND EXISTS (SELECT FROM fedis.audit_events e JOIN fedis.login_freezes f ON f.id::text=e.new_state->>'decision'
            WHERE e.actor_user_id=(SELECT user_id FROM fedis.account_memberships WHERE account_id=$2)
            AND e.target_user_id=$1 AND f.user_id=$1 AND f.actor_id=e.actor_user_id
            AND f.id::text=$3 AND f.reason='private' AND e.new_state->>'type'='disable')")
        .bind(person).bind(carol).bind(decision["id"].as_str().unwrap()).fetch_one(&mut db).await?);
    // A login freeze belongs only to the affected human, even on a shared account.
    let item = decision["id"].as_str().unwrap().parse::<i64>().unwrap();
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT fedis.appeal_link('bob@one.test',$1)")
            .bind(digest(6).as_slice())
            .fetch_one(&mut db)
            .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT fedis.appeal_link('alice@one.test',$1)")
            .bind(digest(7).as_slice())
            .fetch_one(&mut db)
            .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT fedis.submit_appeal($1,$2,'review')")
            .bind(digest(7).as_slice())
            .bind(item)
            .fetch_one(&mut db)
            .await?
    );
    let approve = |key: u8| {
        post_with_headers(
            &format!("/api/v1/admin/appeals/{item}"),
            "application/json",
            r#"{"action":"approve"}"#,
            &format!("Authorization: Bearer {key:064x}\r\n"),
        )
    };
    assert!(approve(4).starts_with("HTTP/1.1 404"));
    sqlx::query("SELECT fedis.set_staff(user_id,id,ARRAY['review_appeal','review_appeal'],ARRAY[$1::text,$2::text]) FROM fedis.account_memberships WHERE account_id=$3").bind(alice.to_string()).bind(bob.to_string()).bind(carol).execute(&mut db).await?;
    grant(&mut db, carol, 8, "admin:write").await;
    let response = approve(8);
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(sqlx::query_scalar::<_,bool>("SELECT state='active' AND NOT EXISTS (SELECT FROM fedis.browser_sessions WHERE user_id=$1) FROM fedis.users WHERE id=$1").bind(person).fetch_one(&mut db).await?);
    read(id, 2, 401);
    read(id, 5, 401);
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn suspend_profile() -> Result<(), sqlx::Error> {
    use fedis::live::{Channel, Router};
    use sha2::{Digest, Sha256};
    use status_http::{read, send};
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut db, [alice, bob, carol]) = local_accounts().await;
    drop(server);
    let (_root, _server) = serve_with_store(&cluster);
    let digest = |key: u8| -> [u8; 32] { Sha256::digest(format!("{key:064x}")).into() };
    sqlx::query("UPDATE fedis.oauth_applications SET scopes=scopes||ARRAY['admin:write','push']")
        .execute(&mut db)
        .await?;
    sqlx::query(
        "SELECT fedis.set_staff(user_id,id,ARRAY['moderate_account'],ARRAY[$1::text])
        FROM fedis.account_memberships WHERE account_id=$2",
    )
    .bind(bob.to_string())
    .bind(carol)
    .execute(&mut db)
    .await?;
    grant(&mut db, alice, 1, "write").await;
    grant(&mut db, bob, 2, "write").await;
    grant(&mut db, bob, 3, "read").await;
    grant(&mut db, carol, 4, "admin:write").await;
    grant(&mut db, carol, 5, "read").await;
    sqlx::query("INSERT INTO fedis.local_follows(follower,followed,active) VALUES($1,$2,true)")
        .bind(carol)
        .bind(bob)
        .execute(&mut db)
        .await?;
    sqlx::query(
        "INSERT INTO fedis.media(account_id,uploader,kind,state)
        SELECT account_id,id,'image','ready' FROM fedis.account_memberships WHERE account_id=$1",
    )
    .bind(bob)
    .execute(&mut db)
    .await?;
    sqlx::query("INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type)
        VALUES('d'||repeat('1',64),1,1,'full',10,'image/png')").execute(&mut db).await?;
    let post = send(
        "/api/v1/statuses",
        2,
        "status=photo&visibility=private&media_ids[]=1",
        "photo",
    );
    let id = post["id"].as_str().unwrap();
    let owner: i64 =
        sqlx::query_scalar("SELECT user_id FROM fedis.account_memberships WHERE account_id=$1")
            .bind(bob)
            .fetch_one(&mut db)
            .await?;
    sqlx::query("WITH member AS (INSERT INTO fedis.account_memberships(account_id,user_id,role)
        SELECT $1,user_id,'manager' FROM fedis.account_memberships WHERE account_id=$2 RETURNING id)
        INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
        SELECT $3,$4,m.id,a.id,a.grant_generation,'https://a.test/end',ARRAY['read','push']
        FROM member m JOIN fedis.oauth_applications a ON a.id>0")
        .bind(bob).bind(alice).bind(digest(6).as_slice()).bind(vec![6u8;32]).execute(&mut db).await?;
    sqlx::query(
        "INSERT INTO fedis.push_subscriptions(token_digest,membership_id,sealed,preferences)
         SELECT $1,membership_id,$2,'{}' FROM fedis.user_tokens WHERE token_digest=$1",
    )
    .bind(digest(6).as_slice())
    .bind(vec![0u8; 41])
    .execute(&mut db)
    .await?;
    sqlx::query("INSERT INTO fedis.authorization_codes
        SELECT code_digest,membership_id,application_id,grant_generation,callback,scopes,NULL,now()+interval '1 minute'
        FROM fedis.user_tokens WHERE token_digest=$1").bind(digest(6).as_slice()).execute(&mut db).await?;
    let pool = sqlx::PgPool::connect_with(cluster.primary().username("fedis_runtime")).await?;
    let router = Router::new(pool.clone(), "one.test".into());
    let (connection, writer) = router.connect(digest(6)).await?;
    router.subscribe(connection, Channel::Home).await?;
    let media = || {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM fedis.media_read(1,1,'full',$1,NULL))",
        )
        .bind(digest(5).to_vec())
        .fetch_one(&pool)
    };
    read(id, 3, 200);
    read(id, 6, 200);
    read(id, 5, 200);
    assert!(media().await?);
    let path = format!("/api/v1/admin/accounts/{bob}/action");
    let decide = |action: &str| {
        send(&path, 4, &format!("type={action}"), "moderation")["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let first = decide("suspend");
    let second = decide("suspend");
    decide(&format!("reverse&decision_id={first}"));
    read(id, 3, 401);
    read(id, 6, 401);
    read(id, 5, 404);
    assert!(!media().await?);
    assert!(router.subscribe(connection, Channel::Home).await.is_err());
    tokio::time::timeout(
        std::time::Duration::from_secs(4),
        writer.run(async |_| panic!("unexpected delivery")),
    )
    .await
    .unwrap();
    let other = send(
        "/api/v1/statuses",
        1,
        "status=still+active&visibility=public",
        "other",
    );
    assert_eq!(
        read(other["id"].as_str().unwrap(), 5, 200)["account"]["id"],
        alice.to_string()
    );
    assert!(sqlx::query_scalar::<_,bool>("SELECT fedis.webfinger('bob') IS NULL
        AND NOT EXISTS (SELECT FROM fedis.user_tokens JOIN fedis.account_memberships m ON m.id=membership_id WHERE m.account_id=$1)
        AND NOT EXISTS (SELECT FROM fedis.authorization_codes)
        AND NOT EXISTS (SELECT FROM fedis.push_subscriptions)
        AND (SELECT count(*) FROM fedis.actor_updates)=1").bind(bob).fetch_one(&mut db).await?);
    decide(&format!("disable&user_id={owner}&confirm_profiles={bob}"));
    decide(&format!("reverse&decision_id={second}"));
    read(id, 5, 200);
    read(id, 3, 401);
    read(id, 6, 401);
    assert!(media().await?);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT state='disabled' AND (SELECT count(*) FROM fedis.actor_updates)=2
        FROM fedis.users WHERE id=$1"
        )
        .bind(owner)
        .fetch_one(&mut db)
        .await?
    );
    support::check_counts(&mut db).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn appeal_review() -> Result<(), sqlx::Error> {
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use status_http::send;
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut db, [alice, bob, carol]) = local_accounts().await;
    drop(server);
    let pool = sqlx::PgPool::connect_with(cluster.primary().username("fedis_runtime")).await?;
    let mail = fedis::LocalMail::default();
    let listener = tokio::net::TcpListener::bind(HTTP).await.unwrap();
    let server = tokio::spawn(fedis::serve_with_mail(
        listener,
        pool.clone(),
        "one.test".into(),
        mail.clone(),
        std::future::pending(),
    ));
    sqlx::query("UPDATE fedis.oauth_applications SET scopes=scopes||ARRAY['admin:write']")
        .execute(&mut db)
        .await?;
    sqlx::query("SELECT fedis.set_staff(user_id,id,ARRAY['moderate_account','review_appeal'],ARRAY[$1::text,$1]) FROM fedis.account_memberships WHERE account_id=$2").bind(alice.to_string()).bind(carol).execute(&mut db).await?;
    grant(&mut db, carol, 4, "admin:write").await;
    grant(&mut db, alice, 1, "write").await;
    let deleted = send(
        "/api/v1/statuses",
        1,
        "status=removed&visibility=public",
        "removed",
    );
    status_http::mutate("DELETE", deleted["id"].as_str().unwrap(), 1, "", &[200]);
    sqlx::query("INSERT INTO fedis.local_follows(follower,followed,active) VALUES($1,$2,true)")
        .bind(bob)
        .bind(alice)
        .execute(&mut db)
        .await?;
    let report:i64=sqlx::query_scalar("INSERT INTO fedis.reports(reporter,membership_id,target,comment,category,rules,resolved_at,hold_until)
        SELECT $1,id,$2,'confidential','violation','[{\"id\":42}]',now()-interval '31 days',now()-interval '1 day' FROM fedis.account_memberships WHERE account_id=$1 RETURNING id")
        .bind(bob).bind(alice).fetch_one(&mut db).await?;
    sqlx::query("INSERT INTO fedis.report_posts VALUES($1,42,1,true,'{}')")
        .bind(report)
        .execute(&mut db)
        .await?;
    sqlx::query("INSERT INTO fedis.report_media VALUES($1,42,1,77,1,NULL)")
        .bind(report)
        .execute(&mut db)
        .await?;
    let path = format!("/api/v1/admin/accounts/{alice}/action");
    let other = send(&path, 4, "type=suspend", "other");
    let decision = send(
        &path,
        4,
        &format!("type=suspend&report_id={report}&text=private"),
        "appealed",
    );
    let id = decision["id"].as_str().unwrap();
    let item = id.parse::<i64>().unwrap();
    sqlx::query("DELETE FROM fedis.local_follows WHERE follower=$1 AND followed=$2")
        .bind(bob)
        .bind(alice)
        .execute(&mut db)
        .await?;
    let request = |body: Value, code: u16| {
        let response = post("/appeals", "application/json", &body.to_string());
        assert!(
            response.starts_with(&format!("HTTP/1.1 {code} ")),
            "{response}"
        );
        response.split_once("\r\n\r\n").unwrap().1.to_owned()
    };
    request(json!({"action":"link","email":"alice@one.test"}), 204);
    let proof = mail.take_appeal("alice@one.test").unwrap();
    let inbox = request(json!({"action":"inbox","proof":proof}), 200);
    assert!(
        !inbox.contains("private")
            && !inbox.contains("reporter")
            && !inbox.contains("confidential")
    );
    let notices: Value = serde_json::from_str(&inbox).unwrap();
    assert_eq!(notices[0]["id"], id);
    assert_eq!(notices[0]["rules"][0]["id"], 42);
    assert_eq!(notices[0]["reason"], "violation");
    let submit = |key: &str, id: &Value, status| {
        request(
            json!({"action":"submit","proof":key,"id":id,"message":"please review"}),
            status,
        )
    };
    submit("bad", &decision["id"], 404);
    assert!(sqlx::query_scalar::<_,bool>("SELECT a.deadline=e.occurred_at+interval '20 days' AND a.retain_until=e.occurred_at+interval '30 days' FROM fedis.appeals a JOIN fedis.audit_events e ON e.new_state->>'decision'=a.decision::text WHERE a.decision=$1").bind(item).fetch_one(&mut db).await?);
    sqlx::query("UPDATE fedis.appeals SET deadline=now() WHERE decision<>$1")
        .bind(item)
        .execute(&mut db)
        .await?;
    submit(&proof, &other["id"], 404);
    submit(&proof, &decision["id"], 204);
    submit(&proof, &decision["id"], 404);
    sqlx::query("UPDATE fedis.appeals SET retain_until=now()")
        .execute(&mut db)
        .await?;
    let expire = "SELECT fedis.expire_evidence($1)";
    assert!(
        !sqlx::query_scalar::<_, bool>(expire)
            .bind(report)
            .fetch_one(&mut db)
            .await?
    );
    let review = |action: &str| {
        post_with_headers(
            &format!("/api/v1/admin/appeals/{id}"),
            "application/json",
            &json!({"action":action}).to_string(),
            &format!("Authorization: Bearer {:064x}\r\n", 4),
        )
    };
    let read = review("read_appeal");
    assert!(read.contains("please review"), "{read}");
    let mut tx = pool.begin().await?;
    let digest = Sha256::digest(format!("{:064x}", 4));
    let result: String = sqlx::query_scalar("SELECT fedis.review_appeal($1,$2,'approve')")
        .bind(digest.as_slice())
        .bind(item)
        .fetch_one(&mut *tx)
        .await?;
    assert!(result.contains("true"));
    let (cleanup, duplicate, second, commit) = tokio::join!(
        sqlx::query_scalar::<_, bool>(expire)
            .bind(report)
            .fetch_one(&mut db),
        sqlx::query_scalar::<_, bool>("SELECT fedis.submit_appeal($1,$2,'again')")
            .bind(Sha256::digest(&proof).to_vec())
            .bind(item)
            .fetch_one(&pool),
        sqlx::query_scalar::<_, Option<String>>("SELECT fedis.review_appeal($1,$2,'reject')")
            .bind(digest.as_slice())
            .bind(item)
            .fetch_one(&pool),
        async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            tx.commit().await
        }
    );
    commit?;
    assert!(cleanup?);
    assert!(!duplicate?);
    assert_eq!(second?, None);
    assert!(sqlx::query_scalar::<_,bool>("SELECT suspended AND NOT EXISTS(SELECT FROM fedis.report_media)
        AND NOT EXISTS(SELECT FROM fedis.user_tokens t JOIN fedis.account_memberships m ON m.id=t.membership_id WHERE m.account_id=$1)
        AND (SELECT reversed_at IS NOT NULL FROM fedis.account_decisions WHERE id=$2)
        AND NOT EXISTS(SELECT FROM fedis.local_follows) AND NOT EXISTS (SELECT FROM fedis.posts WHERE deleted_at IS NULL OR source_text IS NOT NULL)
        FROM fedis.accounts WHERE id=$1").bind(alice).bind(item).fetch_one(&mut db).await?);
    server.abort();
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn domain_rules() -> Result<(), sqlx::Error> {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, _]) = local_accounts().await;
    sqlx::query("UPDATE fedis.oauth_applications SET scopes=scopes||ARRAY['admin:read:domain_blocks','admin:write:domain_blocks']").execute(&mut db).await?;
    sqlx::query("SELECT fedis.set_staff(user_id,id,ARRAY['manage_domain','manage_domain'],
        ARRAY['xn--bcher-kva.test','chat.xn--bcher-kva.test']) FROM fedis.account_memberships WHERE account_id=$1")
        .bind(alice).execute(&mut db).await?;
    grant(&mut db, alice, 1, "admin:write:domain_blocks").await;
    grant(&mut db, alice, 2, "admin:read:domain_blocks").await;
    grant(&mut db, bob, 3, "admin:read:domain_blocks").await;
    grant(&mut db, bob, 4, "admin:write:domain_blocks").await;
    let remote:i64 = sqlx::query_scalar("SELECT fedis.cache_actor('https://chat.xn--bcher-kva.test/a','a','chat.xn--bcher-kva.test','key','pem','https://chat.xn--bcher-kva.test/inbox',NULL)").fetch_one(&mut db).await?;
    sqlx::query("INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,source_text,content_html,audience)
        VALUES(80001,$1,'https://chat.xn--bcher-kva.test/a/p','url',now(),now(),'text','html','public')").bind(remote).execute(&mut db).await?;
    let call = |method: &str, suffix: &str, key: u8, body: &str, status: u16| {
        let media = if body.starts_with('{') {
            "application/json"
        } else {
            "application/x-www-form-urlencoded"
        };
        let mut socket = TcpStream::connect(HTTP).unwrap();
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        write!(socket,"{method} /api/v1/admin/domain_blocks{suffix} HTTP/1.1\r\nHost: one.test\r\nAuthorization: Bearer {key:064x}\r\nContent-Type: {media}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status} ")),
            "{response}"
        );
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(headers.contains("cache-control: no-store"));
        serde_json::from_str::<serde_json::Value>(body).unwrap()
    };
    let parent = r#"{"domain":"BÜCHER.test.","severity":"suspend","reject_reports":true,"private_comment":"sensitive","obfuscate":true}"#;
    call("POST", "", 2, parent, 403);
    call("POST", "", 4, parent, 404);
    call("POST", "", 1, "domain=127.0.0.1&severity=suspend", 422);
    call("POST", "", 1, "domain=elsewhere.test&severity=noop", 404);
    let child = call(
        "POST",
        "",
        1,
        "domain=chat.xn--bcher-kva.test&severity=silence&reject_media=true",
        200,
    );
    let child_path = format!("/{}", child["id"].as_str().unwrap());
    status_http::read("80001", 0, 200);
    let rule = call("POST", "", 1, parent, 200);
    assert_eq!(rule["domain"], "xn--bcher-kva.test");
    assert!(rule.get("private_comment").is_none());
    let path = format!("/{}", rule["id"].as_str().unwrap());
    call("POST", "", 1, parent, 409);
    call("GET", &path, 1, "", 403);
    call("GET", &path, 3, "", 404);
    call("GET", "", 3, "", 403);
    let page = call("GET", "", 2, "", 200);
    assert_eq!(page[0]["private_comment"], "sensitive");
    assert_eq!(page[0]["source"], "manual");
    assert_eq!(page[1]["id"], child["id"]);
    status_http::read("80001", 0, 404);
    call("DELETE", &path, 4, "", 404);
    assert_eq!(
        call("PUT", &path, 1, "reject_reports=false", 200)["revision"],
        2
    );
    status_http::read("80001", 0, 404);
    call("DELETE", &path, 1, "", 200);
    status_http::read("80001", 0, 200);
    assert!(sqlx::query_scalar::<_,bool>("SELECT NOT suspended AND silenced AND media AND NOT reports FROM fedis.domain_limits('chat.xn--bcher-kva.test')").fetch_one(&mut db).await?);
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT media FROM fedis.domain_limits('notchat.xn--bcher-kva.test')"
        )
        .fetch_one(&mut db)
        .await?
    );
    sqlx::query("UPDATE fedis.accounts SET suspended=true WHERE id=$1")
        .bind(remote)
        .execute(&mut db)
        .await?;
    call("DELETE", &child_path, 1, "", 200);
    status_http::read("80001", 0, 404);
    assert!(sqlx::query_scalar::<_,bool>("SELECT count(*)=5 AND bool_and(actor_user_id IS NOT NULL AND e::text NOT LIKE '%sensitive%') FROM fedis.audit_events e WHERE action='manage_domain'").fetch_one(&mut db).await?);
    sqlx::query("REVOKE INSERT ON fedis.audit_events FROM fedis_migrator")
        .execute(&mut db)
        .await?;
    call("POST", "", 1, parent, 503);
    call("GET", "", 2, "", 503);
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT NOT EXISTS(SELECT FROM fedis.domain_rules)")
            .fetch_one(&mut db)
            .await?
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn shared_abuse_limits() -> Result<(), sqlx::Error> {
    let _port = HTTP_PORT.lock().await;
    let (cluster, first, mut db, [alice, bob, carol]) = local_accounts().await;
    grant(&mut db, alice, 1, "write").await;
    grant(&mut db, bob, 2, "write").await;
    grant(&mut db, bob, 3, "write").await;
    grant(&mut db, carol, 4, "write").await;
    let send = |path: &str, key: u8, body: &str, code: u16| {
        let response = post_with_headers(
            path,
            "application/x-www-form-urlencoded",
            body,
            &format!("Authorization: Bearer {key:064x}\r\n"),
        );
        assert!(
            response.starts_with(&format!("HTTP/1.1 {code} ")),
            "{response}"
        );
        if code == 429 {
            let retry = response
                .lines()
                .find_map(|line| line.strip_prefix("retry-after: "))
                .unwrap()
                .parse::<i32>()
                .unwrap();
            assert!((1..=60).contains(&retry));
            assert!(response.contains("cache-control: no-store"));
        }
    };
    let report = |key, code| send("/api/v1/reports", key, &format!("account_id={alice}"), code);
    for _ in 0..10 {
        report(2, 200);
    }
    drop(first);
    let _second = serving(&cluster.address(5432), "one.test");
    for _ in 0..10 {
        report(3, 200);
    }
    report(2, 429);
    report(4, 200);
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT suspended FROM fedis.accounts WHERE id=$1")
            .bind(alice)
            .fetch_one(&mut db)
            .await?
    );
    let post = |text: &str, code| {
        send(
            "/api/v1/statuses",
            1,
            &format!("status={text}&visibility=public"),
            code,
        )
    };
    for _ in 0..8 {
        post("same", 200);
    }
    post("same", 429);
    post("different", 200);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM fedis.review_priority WHERE reason='duplicate'"
        )
        .fetch_one(&mut db)
        .await?,
        21
    );
    sqlx::query("UPDATE fedis.abuse_counts SET expires_at=now()")
        .execute(&mut db)
        .await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.review_priority")
            .fetch_one(&mut db)
            .await?,
        0
    );
    post("same", 200);
    report(2, 200);

    post(&"@a+".repeat(64), 200);
    post(&"@b+".repeat(64), 200);
    post("@c", 429);
    post("plain", 200);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.review_priority")
            .fetch_one(&mut db)
            .await?,
        0
    );
    // Race two independent PostgreSQL backends for the last follow.
    let mut other = connect(&cluster.primary()).await.unwrap();
    let follow = "SELECT fedis.admit(NULL,'https://busy.test/a','busy.test','follow',0,NULL)";
    sqlx::query(follow).execute(&mut db).await?;
    sqlx::query("UPDATE fedis.abuse_counts SET hits=39 WHERE reason='actor_follow'")
        .execute(&mut db)
        .await?;
    let (a, b) = tokio::try_join!(
        sqlx::query_scalar::<_, i32>(follow).fetch_one(&mut db),
        sqlx::query_scalar::<_, i32>(follow).fetch_one(&mut other)
    )?;
    assert_ne!(a == 0, b == 0);
    let mut remote = async |host: &str, n: i32| {
        sqlx::query_scalar::<_, i32>("SELECT fedis.admit(NULL,$1,$2,'report',0,NULL)")
            .bind(format!("https://{host}/users/{n}"))
            .bind(host)
            .fetch_one(&mut db)
            .await
    };
    for n in 0..80 {
        assert_eq!(remote("busy.test", n).await?, 0);
    }
    assert!(remote("busy.test", 80).await? > 0);
    assert_eq!(remote("quiet.test", 1).await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn android_profile() -> Result<(), sqlx::Error> {
    use serde_json::json;
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, _]) = local_accounts().await;
    grant(&mut admin, alice, 1, "read").await;
    grant(&mut admin, bob, 2, "write").await;
    let id: i64 = sqlx::query_scalar("SELECT fedis.cache_actor('https://peer.test/users/bob','Bob','peer.test','k','p','i',NULL)")
        .fetch_one(&mut admin).await?;
    let path = format!("/api/v1/accounts/{id}");
    let card = feed(&path, 1, 200).1;
    assert_search_account(&card);
    assert_eq!(card["acct"], "bob@peer.test");
    assert_eq!(feed(&format!("{path}/featured_tags"), 1, 200).1, json!([]));
    let rel = format!("/api/v1/accounts/relationships?id%5B%5D={id}&with_suspended=true");
    let familiar = format!("/api/v1/accounts/familiar_followers?id%5B%5D={id}");
    feed(&familiar, 0, 401);
    assert_eq!(
        feed(&familiar, 1, 200).1,
        json!([{"id":id.to_string(),"accounts":[]}])
    );
    feed(&rel, 0, 401);
    feed(&rel, 2, 403);
    grant(&mut admin, alice, 3, "read:follows").await;
    assert_eq!(feed(&rel, 3, 200).1, feed(&rel, 1, 200).1);
    let status = feed(&rel, 1, 200).1;
    assert_eq!(status[0]["id"], id.to_string());
    assert_eq!(status[0]["following"], false);
    assert_eq!(status[0]["requested"], false);
    sqlx::query("INSERT INTO fedis.local_follows(follower,followed,active) VALUES($1,$2,false),($2,$1,true)")
        .bind(alice).bind(id).execute(&mut admin).await?;
    let status = feed(&rel, 1, 200).1;
    assert_eq!(status[0]["requested"], true);
    assert_eq!(status[0]["followed_by"], true);
    sqlx::query("UPDATE fedis.local_follows SET active=true WHERE follower=$1 AND followed=$2")
        .bind(alice)
        .bind(id)
        .execute(&mut admin)
        .await?;
    assert_eq!(feed(&rel, 1, 200).1[0]["following"], true);
    sqlx::query("INSERT INTO fedis.local_blocks VALUES($1,$2)")
        .bind(alice)
        .bind(id)
        .execute(&mut admin)
        .await?;
    assert_eq!(feed(&rel, 1, 200).1[0]["blocking"], true);
    feed(&path, 1, 404);
    feed(&format!("{path}/featured_tags"), 1, 404);
    feed(&format!("{path}/statuses?pinned=true"), 1, 404);
    feed(&path, 0, 200);
    sqlx::query("UPDATE fedis.accounts SET suspended=true WHERE id=$1")
        .bind(id)
        .execute(&mut admin)
        .await?;
    feed(&path, 0, 404);
    Ok(())
}

#[path = "serve/cors.rs"]
mod cors;

fn profile_form(fields: &[(&str, &str)]) -> String {
    let mut body = String::new();
    for (name, value) in fields {
        body.push_str(&format!("--android\r\nContent-Disposition: form-data; name=\"{name}\"\r\nContent-Length: {}\r\n\r\n{value}\r\n",value.len()));
    }
    body + "--android--\r\n"
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn android_profile_counts() -> Result<(), sqlx::Error> {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol]) = local_accounts().await;
    defer_home(&mut db).await;
    grant(&mut db, alice, 1, "read").await;
    grant(&mut db, alice, 2, "write").await;
    let verify = || feed("/api/v1/accounts/verify_credentials", 1, 200).1;
    assert_eq!(verify()["following_count"], 0);
    sqlx::query(
        "INSERT INTO fedis.local_follows(follower,followed,active) VALUES
        ($1,$2,true),($1,$3,true),($2,$1,true),($3,$1,false)",
    )
    .bind(alice)
    .bind(bob)
    .bind(carol)
    .execute(&mut db)
    .await?;
    for (n, visibility) in ["public", "public", "followers"].iter().enumerate() {
        sqlx::query(
            "SELECT fedis.publish(token_digest,NULL,$1,'',false,'en',$2,'{}')
            FROM fedis.user_tokens WHERE scopes=ARRAY['write']",
        )
        .bind(format!("post {n}"))
        .bind(visibility)
        .execute(&mut db)
        .await?;
    }
    let account = feed(&format!("/api/v1/accounts/{alice}"), 1, 200).1;
    let statuses = feed(&format!("/api/v1/accounts/{alice}/statuses"), 1, 200).1;
    assert!(statuses[0]["account"].get("source").is_none());
    for row in [
        verify(),
        account,
        statuses[0]["account"].clone(),
        profile_patch(2, &profile_form(&[("note", "hello")]), 200),
    ] {
        assert_eq!(row["following_count"], 2);
        assert_eq!(row["followers_count"], 1);
        assert_eq!(row["statuses_count"], 2);
    }
    sqlx::query("DELETE FROM fedis.local_follows WHERE follower=$1 AND followed=$2")
        .bind(alice)
        .bind(bob)
        .execute(&mut db)
        .await?;
    sqlx::query("SELECT fedis.delete_status((SELECT id FROM fedis.posts WHERE source_text='post 0'),token_digest)
        FROM fedis.user_tokens WHERE scopes=ARRAY['write']").execute(&mut db).await?;
    assert_eq!(verify()["following_count"], 1);
    assert_eq!(verify()["statuses_count"], 1);
    Ok(())
}

fn profile_patch(key: u8, body: &str, status: u16) -> serde_json::Value {
    patch_credentials(key, "multipart/form-data; boundary=android", body, status)
}

fn patch_credentials(key: u8, media: &str, body: &str, status: u16) -> serde_json::Value {
    let response = request_with_body(
        "PATCH",
        "/api/v1/accounts/update_credentials",
        media,
        body,
        &format!("Authorization: Bearer {key:064x}\r\n"),
    );
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(
        headers.starts_with(&format!("HTTP/1.1 {status} ")),
        "{response}"
    );
    assert!(headers.contains("cache-control: no-store"));
    let value: serde_json::Value = serde_json::from_str(body).unwrap();
    if status != 200 {
        assert!(value["error"].is_string());
    }
    value
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn android_profile_text() -> Result<(), sqlx::Error> {
    use sha2::{Digest, Sha256};
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut admin, [alice, bob, _]) = local_accounts().await;
    sqlx::query("SELECT fedis.enroll_client(client_id) FROM fedis.oauth_applications WHERE id>0")
        .execute(&mut admin)
        .await?;
    grant(&mut admin, alice, 1, "write").await;
    grant(&mut admin, alice, 2, "write:accounts").await;
    grant(&mut admin, alice, 3, "read").await;
    sqlx::query(
        "INSERT INTO fedis.app_tokens(token_digest,application_id,grant_generation,scopes)
        SELECT $1,id,grant_generation,ARRAY['read'] FROM fedis.oauth_applications WHERE id>0",
    )
    .bind(Sha256::digest(format!("{:064x}", 4)).as_slice())
    .execute(&mut admin)
    .await?;
    let read = || feed("/api/v1/accounts/verify_credentials", 3, 200).1;
    let public = |id| feed(&format!("/api/v1/accounts/{id}"), 0, 200).1;
    let other = public(bob);
    let mut expected = read();
    for (key, fields, name, note, html) in [
        (2, vec![("display_name", "Zoë 🦊")], "Zoë 🦊", "", ""),
        (
            1,
            vec![("note", "<bio>&")],
            "Zoë 🦊",
            "<bio>&",
            "&lt;bio&gt;&amp;",
        ),
        (
            2,
            vec![("display_name", "")],
            "",
            "<bio>&",
            "&lt;bio&gt;&amp;",
        ),
        (2, vec![("note", "")], "", "", ""),
        (
            2,
            vec![("display_name", "猫"), ("note", "é\n<b>&")],
            "猫",
            "é\n<b>&",
            "é\n&lt;b&gt;&amp;",
        ),
    ] {
        expected["display_name"] = name.into();
        expected["note"] = html.into();
        expected["source"]["note"] = note.into();
        assert_eq!(profile_patch(key, &profile_form(&fields), 200), expected);
        assert_eq!(read(), expected);
    }
    // Browsers send line breaks as CRLF. They count and return as one character.
    let lines = format!("{}é", "\n".repeat(4095));
    let sent = profile_form(&[("note", &lines.replace('\n', "\r\n"))]);
    assert_eq!(profile_patch(2, &sent, 200)["source"]["note"], lines);
    profile_patch(2, &profile_form(&[("note", "é\r\n<b>&")]), 200);
    assert_eq!(read(), expected);
    drop(server);
    let _server = serving(&cluster.address(5432), "one.test");
    assert_eq!(read(), expected);
    let card = public(alice);
    for field in ["display_name", "note", "uri", "username", "acct", "id"] {
        assert_eq!(card[field], expected[field]);
    }
    assert!(card.get("source").is_none());
    let edit = profile_form(&[("note", "changed")]);
    for body in [
        edit.replace("--android--", "--android"),
        edit.replace("name=\"note\"", "name=\"note\"; filename=\"file\""),
        edit.replace("changed", "invalid\0"),
        profile_form(&[]),
        profile_form(&[("note", "changed"), ("note", "")]),
        profile_form(&[("note", "changed"), ("locked", "true")]),
        profile_form(&[("note", "changed"), ("display_name", &"猫".repeat(257))]),
        profile_form(&[("display_name", "changed"), ("note", &"é".repeat(4097))]),
    ] {
        profile_patch(2, &body, 400);
    }
    profile_patch(2, &profile_form(&[("note", &"x".repeat(32768))]), 413);
    profile_patch(3, &edit, 403);
    profile_patch(4, &edit, 422);
    assert_eq!(read(), expected);

    // Hold the revocation uncommitted until the PATCH has authenticated
    // and is waiting for its write locks.
    let mut monitor = connect(&cluster.primary()).await.unwrap();
    sqlx::query("BEGIN").execute(&mut admin).await?;
    sqlx::query("INSERT INTO fedis.membership_permissions SELECT id,'edit_profile',false FROM fedis.account_memberships WHERE account_id=$1")
        .bind(alice).execute(&mut admin).await?;
    let pending = std::thread::spawn(|| profile_patch(2, &profile_form(&[("note", "race")]), 401));
    wait_for_runtime_lock(&mut monitor).await;
    sqlx::query("COMMIT").execute(&mut admin).await?;
    pending.join().unwrap();
    profile_patch(1, &edit, 401);
    grant(&mut admin, alice, 5, "write:accounts").await;
    profile_patch(5, &edit, 403);
    assert_eq!(public(alice), card);
    assert_eq!(public(bob), other);
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn android_profile_fields() {
    use serde_json::json;
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, _]) = local_accounts().await;
    grant(&mut admin, alice, 1, "write:accounts").await;
    grant(&mut admin, alice, 2, "read").await;
    let read = || feed("/api/v1/accounts/verify_credentials", 2, 200).1;
    let public = |id| feed(&format!("/api/v1/accounts/{id}"), 0, 200).1;
    let patch = |parts: &[(&str, &str)]| profile_patch(1, &profile_form(parts), 200);
    let check =
        |account: serde_json::Value, source: serde_json::Value, rendered: serde_json::Value| {
            assert_eq!(account["source"]["fields"], source);
            assert_eq!(account["fields"], rendered);
            assert_eq!(read(), account);
            let card = public(alice);
            assert_eq!(card["fields"], rendered);
            assert!(card.get("source").is_none());
        };
    let n = "fields_attributes[0][name]";
    let v = "fields_attributes[0][value]";
    let n1 = "fields_attributes[1][name]";
    let v1 = "fields_attributes[1][value]";
    let field = |name: &str, value: &str| json!({"name":name,"value":value,"verified_at":null});
    let a = field("Site", "https://one.test/");
    let b = field("<b>", "<img src=x>&猫");
    let safe = field("&lt;b&gt;", "&lt;img src=x&gt;&amp;猫");
    check(
        patch(&[
            (v1, "<img src=x>&猫"),
            (n, "Site"),
            (n1, "<b>"),
            (v, "https://one.test/"),
        ]),
        json!([a, b]),
        json!([a, safe]),
    );
    check(
        patch(&[
            (n, "<b>"),
            (v, "<img src=x>&猫"),
            (n1, "Site"),
            (v1, "https://one.test/"),
        ]),
        json!([b, a]),
        json!([safe, a]),
    );
    let four = json!([
        field("A", "1"),
        field("B", "2"),
        field("C", "3"),
        field("D", "4")
    ]);
    check(
        patch(&[
            (n, "A"),
            (v, "1"),
            (n1, "B"),
            (v1, "2"),
            ("fields_attributes[2][name]", "C"),
            ("fields_attributes[2][value]", "3"),
            ("fields_attributes[3][name]", "D"),
            ("fields_attributes[3][value]", "4"),
        ]),
        four.clone(),
        four,
    );
    assert_eq!(public(bob)["fields"], json!([]));
    let long = "猫".repeat(255);
    let edited = json!([field("Site", &long)]);
    check(
        patch(&[(n, "Site"), (v, &long)]),
        edited.clone(),
        edited.clone(),
    );
    let saved = patch(&[("display_name", "Alice")]);
    check(saved.clone(), edited.clone(), edited);
    for parts in [
        vec![(n, "X")],
        vec![(v, "Y")],
        vec![(n, "X"), (v1, "Y")],
        vec![(n, "X"), (v, "Y"), (n, "Z")],
        vec![(n, "X"), (v, "Y"), (v, "Z")],
        vec![(n1, "X"), (v1, "Y")],
        vec![(n, " "), (v, "Y")],
        vec![
            (n, "X"),
            (v, "Y"),
            ("fields_attributes[0][verified_at]", "2025-01-01"),
        ],
        vec![
            ("fields_attributes[999999999999999999999][name]", "X"),
            (v, "Y"),
        ],
        vec![
            ("fields_attributes[4][name]", "X"),
            ("fields_attributes[4][value]", "Y"),
        ],
    ] {
        profile_patch(1, &profile_form(&parts), 400);
    }
    let over = "x".repeat(256);
    for (name, value) in [(&over[..], "Y"), ("X", &over[..])] {
        profile_patch(
            1,
            &profile_form(&[("display_name", "Changed"), (n, name), (v, value)]),
            400,
        );
    }
    assert_eq!(read(), saved);
    check(patch(&[(n, ""), (v, "")]), json!([]), json!([]));
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn android_profile_settings() -> Result<(), sqlx::Error> {
    use serde_json::json;
    use status_http::send;
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut admin, [alice, bob, _]) = local_accounts().await;
    grant(&mut admin, alice, 1, "write").await;
    grant(&mut admin, alice, 2, "read").await;
    grant(&mut admin, bob, 3, "read").await;
    grant(&mut admin, bob, 5, "write").await;
    grant_editor(&mut admin, alice, bob).await?;
    let patch = |key, body: &str, status| patch_credentials(key, "application/json", body, status);
    let read = |key| feed("/api/v1/accounts/verify_credentials", key, 200).1;
    let prefs = |key| feed("/api/v1/preferences", key, 200).1;
    let other = read(3);
    let mut editor = patch(
        4,
        r#"{"discoverable":false,"indexable":false,"source":{"privacy":"unlisted","language":"fr","quote_policy":"public","home_order":"original"}}"#,
        200,
    );
    patch(4, r#"{"locked":false,"source":{"language":"de"}}"#, 403);
    assert_eq!(prefs(4)["reading:home:order"], "original");
    assert_eq!(prefs(2)["reading:home:order"], "activity");
    assert_eq!(read(4), editor);
    patch(2, r#"{"source":{"privacy":"public"}}"#, 403);
    let shared = profile_patch(
        1,
        &profile_form(&[
            ("note", "winterberry"),
            ("discoverable", "true"),
            ("indexable", "true"),
        ]),
        200,
    );
    assert_eq!(shared["discoverable"], true);
    assert_eq!(shared["source"]["indexable"], true);
    send(
        "/api/v1/statuses",
        1,
        "status=winterberry&visibility=public",
        "public",
    );
    let search = |q| feed(&format!("/api/v2/search?q=winterberry{q}"), 3, 200).1;
    assert_eq!(search("")["accounts"][0]["id"], alice.to_string());
    assert_eq!(
        search("+in:public")["statuses"].as_array().unwrap().len(),
        1
    );
    let saved = patch(
        1,
        r#"{"locked":false,"discoverable":false,"indexable":false,"source":{"privacy":"private","language":"de-AT","quote_policy":"nobody"}}"#,
        200,
    );
    assert_eq!(saved["locked"], false);
    assert_eq!(saved["discoverable"], false);
    assert_eq!(saved["source"]["indexable"], false);
    assert_eq!(search("")["accounts"], json!([]));
    assert_eq!(search("+in:public")["statuses"], json!([]));
    drop(server);
    let _server = serving(&cluster.address(5432), "one.test");
    assert_eq!(read(2), saved);
    let defaults = prefs(2);
    for (field, key, value) in [
        ("privacy", "visibility", "private"),
        ("language", "language", "de-AT"),
        ("quote_policy", "quote_policy", "nobody"),
    ] {
        assert_eq!(defaults[format!("posting:default:{key}")], value);
        assert_eq!(saved["source"][field], value);
    }
    let draft = format!(
        "status=draft&visibility={}&language={}&quote_approval_policy={}",
        defaults["posting:default:visibility"].as_str().unwrap(),
        defaults["posting:default:language"].as_str().unwrap(),
        defaults["posting:default:quote_policy"].as_str().unwrap()
    );
    let published = send("/api/v1/statuses", 1, &draft, "draft");
    let id = published["id"].as_str().unwrap();
    assert_eq!(status_http::read(id, 2, 200)["visibility"], "private");
    status_http::read(id, 3, 404);
    let denied = patch(
        1,
        r#"{"locked":true,"source":{"quote_policy":"followers"}}"#,
        422,
    );
    assert_eq!(denied["error"], "Unsupported quote_policy");
    patch(1, r#"{"source":{"quote_policy":""}}"#, 422);
    for invalid in [
        r#"{"locked":true,"source":{"privacy":"limited"}}"#,
        r#"{"source":{"language":"!"}}"#,
        r#"{"source":{"privacy":null}}"#,
        r#"{"source":{"home_order":null}}"#,
        r#"{"source":{"home_order":"invalid"}}"#,
        r#"{"locked":true,"locked":false}"#,
        r#"{"source":{"language":"en","language":"fr"}}"#,
        r#"{"source":["public","public","fr"]}"#,
        r#"{"source":{"sensitive":true}}"#,
        r#"{"locked":"false"}"#,
    ] {
        patch(1, invalid, 400);
    }
    profile_patch(
        1,
        &profile_form(&[("discoverable", "true"), ("indexable", "1")]),
        400,
    );
    assert_eq!(patch(1, r#"{"locked":null,"source":null}"#, 200), saved);
    let locked = patch(
        1,
        r#"{"locked":true,"indexable":true,"discoverable":true,"source":{"language":null}}"#,
        200,
    );
    assert_eq!(locked["locked"], true);
    assert_eq!(locked["source"]["language"], json!(null));
    assert_eq!(locked["source"]["quote_policy"], "nobody");
    assert_eq!(read(4)["source"]["indexable"], true);
    assert_eq!(read(4)["discoverable"], true);
    // Without a choice of their own members decide about each quote. Others keep theirs.
    let undecided = patch(1, r#"{"source":{"quote_policy":null}}"#, 200);
    assert_eq!(undecided["source"]["quote_policy"], json!(null));
    assert_eq!(undecided["source"]["privacy"], "private");
    assert_eq!(prefs(2)["posting:default:quote_policy"], json!(null));
    assert_eq!(prefs(4)["posting:default:quote_policy"], "public");
    let follow = send(&format!("/api/v1/accounts/{alice}/follow"), 5, "", "follow");
    assert_eq!(follow["requested"], true);
    assert_eq!(follow["following"], false);
    profile_patch(
        1,
        &profile_form(&[("indexable", "false"), ("discoverable", "false")]),
        200,
    );
    editor["source"]["note"] = "winterberry".into();
    assert_eq!(read(4)["source"], editor["source"]);
    assert_eq!(read(3), other);
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn clear_profile_images() -> Result<(), sqlx::Error> {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, _]) = local_accounts().await;
    grant(&mut admin, alice, 1, "write:accounts").await;
    grant(&mut admin, alice, 2, "read").await;
    grant(&mut admin, alice, 3, "write:media").await;
    grant_editor(&mut admin, alice, bob).await?;
    grant(&mut admin, bob, 5, "read").await;
    sqlx::query(
        "INSERT INTO fedis.media(account_id,uploader,kind,state) SELECT account_id,id,'image','ready'
        FROM fedis.account_memberships CROSS JOIN generate_series(1,2) WHERE role='owner' AND account_id=ANY($1)",
    )
    .bind([alice, bob])
    .execute(&mut admin)
    .await?;
    sqlx::query(
        "UPDATE fedis.media m SET uploader=NULL,profile_slot=CASE WHEN EXISTS
        (SELECT FROM fedis.media o WHERE o.account_id=m.account_id AND o.id<m.id) THEN 'header' ELSE 'avatar' END",
    )
    .execute(&mut admin)
    .await?;
    let read = |key| feed("/api/v1/accounts/verify_credentials", key, 200).1;
    let clear = |key: u8, slot: &str, status: u16| {
        let response = request_with_body(
            "DELETE",
            &format!("/api/v1/profile/{slot}"),
            "application/json",
            "",
            &format!("Authorization: Bearer {key:064x}\r\n"),
        );
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status} ")),
            "{response}"
        );
        assert!(status == 404 || response.contains("cache-control: no-store"));
        let body = response.split_once("\r\n\r\n").unwrap().1;
        serde_json::from_str::<serde_json::Value>(body).unwrap_or_default()
    };
    let (mut expected, other) = (read(2), read(5));
    for slot in ["avatar", "header"] {
        assert!(!expected[slot].as_str().unwrap().is_empty());
        // Neither an editor nor another scope nor nobody at all
        for (key, status) in [(4, 403), (2, 403), (3, 403), (9, 401)] {
            clear(key, slot, status);
        }
    }
    clear(1, "banner", 404);
    // A grant can end between its first check and the change.
    let late: Option<String> = sqlx::query_scalar(
        "SELECT fedis.clear_profile_image(sha256(convert_to($1,'UTF8')),'avatar')",
    )
    .bind(format!("{:064x}", 2))
    .fetch_one(&mut admin)
    .await?;
    assert_eq!(late, None);
    assert_eq!(read(2), expected);
    for slot in ["avatar", "header"] {
        for name in [slot.to_owned(), format!("{slot}_static")] {
            expected[name] = "".into();
        }
        // The second time there is nothing left to remove.
        for _ in 0..2 {
            assert_eq!(clear(1, slot, 200), expected);
            assert_eq!(read(2), expected);
        }
    }
    assert_eq!(read(5), other);
    let retired: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT account_id FROM fedis.media WHERE state='retired' AND profile_slot IS NULL",
    )
    .fetch_all(&mut admin)
    .await?;
    assert_eq!(retired, [alice]);
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn android_profile_images() -> Result<(), sqlx::Error> {
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
    use serde_json::Value;
    use std::os::unix::fs::PermissionsExt;

    fn png(color: u8, size: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = PngEncoder::new(&mut bytes);
        encoder
            .set_exif_metadata(b"private-location".to_vec())
            .unwrap();
        encoder
            .write_image(
                &vec![color; 3 * size as usize * size as usize],
                size,
                size,
                ExtendedColorType::Rgb8,
            )
            .unwrap();
        bytes
    }
    fn patch(key: u8, name: &str, images: &[(&str, &[u8])], status: u16) -> Value {
        let fields = [("display_name", name)];
        let mut body = profile_form(if name.is_empty() { &[] } else { &fields })
            .trim_end_matches("--android--\r\n")
            .as_bytes()
            .to_vec();
        for (slot, file) in images {
            write!(body,"--android\r\nContent-Disposition: form-data; name=\"{slot}\"; filename=\"photo.png\"\r\nContent-Type: image/png\r\nContent-Length: {}\r\n\r\n",file.len()).unwrap();
            body.extend_from_slice(file);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(b"--android--\r\n");
        let mut socket = TcpStream::connect(HTTP).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        write!(socket,"PATCH /api/v1/accounts/update_credentials HTTP/1.1\r\nHost: one.test\r\nAuthorization: Bearer {key:064x}\r\nContent-Type: multipart/form-data; boundary=android\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
        socket.write_all(&body).unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status} ")),
            "{response}"
        );
        let result: Value =
            serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
        if status != 200 {
            assert!(result["error"].is_string());
        }
        result
    }
    fn fetch(url: &Value, color: Option<u8>) {
        let path = url
            .as_str()
            .unwrap()
            .strip_prefix("https://one.test")
            .unwrap();
        let mut socket = TcpStream::connect(HTTP).unwrap();
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        write!(
            socket,
            "GET {path} HTTP/1.1\r\nHost: one.test\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut response = Vec::new();
        socket.read_to_end(&mut response).unwrap();
        let Some(color) = color else {
            assert!(response.starts_with(b"HTTP/1.1 404"));
            return;
        };
        let end = memchr::memmem::find(&response, b"\r\n\r\n").unwrap();
        let headers = std::str::from_utf8(&response[..end]).unwrap();
        assert!(
            headers.starts_with("HTTP/1.1 200") && headers.contains("content-type: image/png"),
            "{headers}"
        );
        let bytes = &response[end + 4..];
        assert!(!bytes.windows(4).any(|w| w == b"eXIf"));
        let pixels = image::load_from_memory(bytes).unwrap().to_rgb8();
        assert_eq!(pixels.dimensions(), (3, 3));
        assert_eq!(pixels.into_raw(), vec![color; 27]);
    }
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut admin, [alice, _, _]) = local_accounts().await;
    grant(&mut admin, alice, 1, "write").await;
    grant(&mut admin, alice, 2, "read").await;
    grant(&mut admin, alice, 3, "write:accounts").await;
    grant(&mut admin, alice, 4, "write:media").await;
    let read = || feed("/api/v1/accounts/verify_credentials", 2, 200).1;
    let public = || feed(&format!("/api/v1/accounts/{alice}"), 0, 200).1;
    let initial = read();
    let a = png(10, 3);
    let b = png(20, 3);
    patch(1, "missing", &[("avatar", &a)], 503);
    assert_eq!(read(), initial);
    drop(server);
    let root = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let start = || {
        wait_for_server(configured(
            &cluster.address(5432),
            "one.test",
            "serve",
            &[("FEDIS_MEDIA_ROOT", root.path().to_str().unwrap())],
        ))
    };
    let server = start();
    for key in [3, 4] {
        patch(key, "denied", &[("avatar", &a)], 403);
    }
    sqlx::query("UPDATE fedis.user_tokens SET scopes=ARRAY['write:accounts','write:media'] WHERE scopes=ARRAY['write:accounts']")
        .execute(&mut admin).await?;
    let first = patch(3, "Alice", &[("avatar", &a), ("header", &b)], 200);
    assert_eq!(first, read());
    fetch(&first["avatar"], Some(10));
    fetch(&first["header"], Some(20));
    let second = patch(1, "", &[("avatar", &b)], 200);
    assert_eq!(second["display_name"], "Alice");
    assert_eq!(second["header"], first["header"]);
    let last = patch(1, "B", &[("header", &a)], 200);
    assert_eq!(last["avatar"], second["avatar"]);
    drop(server);
    sqlx::query("UPDATE fedis.media SET created_at=now()-interval '2 days'")
        .execute(&mut admin)
        .await?;
    let _server = start();
    assert_eq!(read(), last);
    let card = public();
    let lookup = feed("/api/v1/accounts/lookup?acct=alice", 0, 200).1;
    sqlx::query(
        "SELECT fedis.publish(token_digest,NULL,'body','',false,NULL,'public','{}')
        FROM fedis.user_tokens WHERE scopes=ARRAY['write']",
    )
    .execute(&mut admin)
    .await?;
    let timeline = feed("/api/v1/timelines/public", 0, 200).1;
    let author = &timeline[0]["account"];
    assert_eq!(author["id"], last["id"]);
    assert_eq!(last["statuses_count"], 0);
    assert_eq!(author["statuses_count"], 1);
    let mut last = last;
    last["statuses_count"] = 1.into();
    for (slot, color) in [("avatar", 20), ("header", 10)] {
        assert_eq!(author[slot], last[slot]);
        assert_eq!(author[format!("{slot}_static")], last[slot]);
        assert_eq!(lookup[slot], last[slot]);
        assert_eq!(card[slot], last[slot]);
        assert_eq!(last[format!("{slot}_static")], last[slot]);
        fetch(&first[slot], None);
        fetch(&last[slot], Some(color));
    }
    let store = fedis::media::Store::open(root.path()).unwrap();
    let deadline = Instant::now() + LIMIT;
    while root.path().read_dir().unwrap().count() != 2 {
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(10));
    }
    patch(1, "bad", &[("avatar", &a), ("header", b"broken")], 422);
    patch(1, "duplicate", &[("avatar", &a), ("avatar", &b)], 400);
    patch(1, "large", &[("header", &vec![0; 8388609])], 413);
    assert_eq!(read(), last);
    assert_eq!(root.path().read_dir().unwrap().count(), 2);
    assert_eq!(store.usage().unwrap().staging, 0);

    let one = std::thread::spawn(|| patch(1, "one", &[("avatar", &png(30, 3))], 200));
    let two = patch(1, "two", &[("avatar", &png(40, 3))], 200);
    let one = one.join().unwrap();
    let winner = read();
    let (loser, color) = if winner == one {
        (two, 30)
    } else {
        assert_eq!(winner, two);
        (one, 40)
    };
    fetch(&loser["avatar"], None);
    fetch(&winner["avatar"], Some(color));
    let before = public();
    // Observe the committed reservation while the isolated decoder is busy.
    let large = png(50, 1500);
    let pending = std::thread::spawn(move || patch(1, "race", &[("header", &large)], 401));
    let deadline = Instant::now() + LIMIT;
    while !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM fedis.media_reservations)")
        .fetch_one(&mut admin)
        .await?
    {
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(2));
    }
    sqlx::query("INSERT INTO fedis.membership_permissions SELECT id,'upload_media',false FROM fedis.account_memberships WHERE account_id=$1").bind(alice).execute(&mut admin).await?;
    pending.join().unwrap();
    grant(&mut admin, alice, 5, "write").await;
    patch(5, "", &[("header", &a)], 403);
    sqlx::query("UPDATE fedis.membership_permissions SET permission='edit_profile' WHERE permission='upload_media'")
        .execute(&mut admin).await?;
    grant(&mut admin, alice, 6, "write").await;
    patch(6, "", &[("header", &a)], 403);
    assert_eq!(public(), before);
    assert_eq!(root.path().read_dir().unwrap().count(), 4);
    fetch(&winner["header"], Some(10));
    Ok(())
}
