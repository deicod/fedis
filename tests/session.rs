#![cfg(unix)]
#[allow(dead_code)]
mod support;

use fedis::{
    database::{connect, migrate},
    session::{Authentication::VerifiedPasskey, authenticate, current},
};
use serde_json::json;
use sqlx::PgPool;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};

const ORIGIN: &str = "https://fedis.test";

struct Browsers(std::process::Child, #[allow(dead_code)] tempfile::TempDir);
impl Browsers {
    fn start(port: u16) -> Self {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            Command::new("openssl")
                .current_dir(&dir)
                .args([
                    "req",
                    "-x509",
                    "-newkey",
                    "rsa:2048",
                    "-nodes",
                    "-days",
                    "1",
                    "-subj",
                    "/CN=fedis.test",
                    "-addext",
                    "subjectAltName=DNS:fedis.test",
                    "-keyout",
                    "key",
                    "-out",
                    "cert"
                ])
                .output()
                .unwrap()
                .status
                .success()
        );
        Self(
            Command::new("python3")
                .current_dir(&dir)
                .args(["-c", include_str!("support/browser.py"), &port.to_string()])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
            dir,
        )
    }

    fn send(
        &mut self,
        data: serde_json::Value,
        status: u16,
    ) -> (Option<String>, String, Option<String>) {
        let (code, set, body, cookie) = self.request(data);
        assert_eq!(code, status);
        (set, body, cookie)
    }

    fn request(
        &mut self,
        data: serde_json::Value,
    ) -> (u16, Option<String>, String, Option<String>) {
        writeln!(self.0.stdin.as_mut().unwrap(), "{data}").unwrap();
        let mut line = String::new();
        BufReader::new(self.0.stdout.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        serde_json::from_str(&line).unwrap()
    }
}
impl Drop for Browsers {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn form(html: &str) -> String {
    format!(
        "csrf={}",
        html.split_once("value=\"")
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap()
    )
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19, Python 3 and openssl"]
async fn two_browsers() {
    let cluster = support::Cluster::start(19);
    let mut admin = connect(&cluster.primary()).await.unwrap();
    sqlx::raw_sql("CREATE ROLE fedis_migrator LOGIN; CREATE ROLE fedis_runtime LOGIN; CREATE ROLE fedis_operator NOLOGIN; CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;").execute(&mut admin).await.unwrap();
    migrate(&cluster.primary().username("fedis_migrator"), "fedis.test")
        .await
        .unwrap();
    let user: i64 = sqlx::query_scalar(
        "INSERT INTO fedis.users(email,state) VALUES ('jo@fedis.test','active') RETURNING id",
    )
    .fetch_one(&mut admin)
    .await
    .unwrap();
    let pool = PgPool::connect_with(cluster.primary().username("fedis_runtime"))
        .await
        .unwrap();
    let db = pool.acquire().await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(fedis::serve(
        listener,
        pool,
        "fedis.test".into(),
        std::future::pending(),
    ));
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || handle.block_on(exercise(port, user, db, admin)))
        .await
        .unwrap();
}

async fn exercise(
    port: u16,
    user: i64,
    mut db: sqlx::pool::PoolConnection<sqlx::Postgres>,
    mut admin: sqlx::PgConnection,
) {
    let mut clients = Browsers::start(port);
    let (set, body, id) = clients.send(json!([0, null, null, null]), 200);
    let old = id.unwrap();
    assert!(set.unwrap() == format!("__Host-fedis={old}; Path=/; Secure; HttpOnly; SameSite=Lax"));
    let old_form = form(&body);
    let second = clients.send(json!([1, null, null, null]), 200).2.unwrap();

    assert_eq!(current(&mut db, &old).await.unwrap(), (None, false));
    let first = authenticate(&mut db, &old, user, VerifiedPasskey)
        .await
        .unwrap()
        .unwrap();
    assert!(current(&mut db, &old).await.is_err());
    assert!(
        authenticate(&mut db, &old, user, VerifiedPasskey)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(current(&mut db, &first).await.unwrap(), (Some(user), true));
    let valid_deadline = sqlx::query_scalar::<_,bool>(
    "SELECT ends_at = authenticated_at + interval '12 hours'
        AND idle_until BETWEEN clock_timestamp()+interval '29 minutes' AND clock_timestamp()+interval '30 minutes'
        FROM fedis.browser_sessions WHERE user_id IS NOT NULL"
).fetch_one(&mut admin).await.unwrap();
    assert!(valid_deadline);
    sqlx::query(
        "UPDATE fedis.browser_sessions
        SET authenticated_at=clock_timestamp()-interval '5 minutes',
            ends_at=clock_timestamp()+interval '1 hour' WHERE user_id IS NOT NULL",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    assert_eq!(current(&mut db, &first).await.unwrap(), (Some(user), false));
    let elevated = authenticate(&mut db, &first, user, VerifiedPasskey)
        .await
        .unwrap()
        .unwrap();
    assert!(current(&mut db, &first).await.is_err());
    assert_eq!(
        current(&mut db, &elevated).await.unwrap(),
        (Some(user), true)
    );
    let valid_deadline = sqlx::query_scalar::<_, bool>(
        "SELECT ends_at <= clock_timestamp()+interval '1 hour'
        FROM fedis.browser_sessions WHERE user_id IS NOT NULL",
    )
    .fetch_one(&mut admin)
    .await
    .unwrap();
    assert!(valid_deadline);
    let other = authenticate(&mut db, &second, user, VerifiedPasskey)
        .await
        .unwrap()
        .unwrap();
    let a = form(&clients.send(json!([0, elevated, null, null]), 200).1);
    let b = form(&clients.send(json!([1, other, null, null]), 200).1);
    for forged in [&old_form, &b, "csrf=fake", &format!("{a}&{a}")] {
        clients.send(json!([0, null, forged, ORIGIN]), 403);
    }
    clients.send(json!([0, null, a, null]), 403);
    clients.send(json!([0, null, a, "https://other.test"]), 403);
    let (clear, _, empty) = clients.send(json!([0, null, a, ORIGIN]), 204);
    assert!(clear.unwrap().contains("Max-Age=0") && empty.is_none());
    assert!(current(&mut db, &elevated).await.is_err());
    assert!(
        clients
            .send(json!([1, null, null, null]), 200)
            .1
            .contains("Signed in")
    );
    sqlx::query("UPDATE fedis.users SET state='disabled'")
        .execute(&mut admin)
        .await
        .unwrap();
    clients.send(json!([1, null, null, null]), 403);
    for statement in [
        "UPDATE fedis.browser_sessions SET idle_until=clock_timestamp()",
        "UPDATE fedis.browser_sessions SET ends_at=clock_timestamp()",
    ] {
        clients.send(json!([0, null, null, null]), 200);
        sqlx::query(statement).execute(&mut admin).await.unwrap();
        clients.send(json!([0, null, null, null]), 403);
    }
}

#[path = "session/passkey.rs"]
mod passkey;
