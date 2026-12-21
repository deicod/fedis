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
    Server(
        Command::new(env!("CARGO_BIN_EXE_fedis"))
            .env_clear()
            .env(
                "DATABASE_URL",
                format!("postgres://fedis_runtime:synthetic-secret@{address}/postgres"),
            )
            .env("FEDIS_DOMAIN", domain)
            .arg("serve")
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

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn validates_before_listening() {
    drop(TcpListener::bind(HTTP).unwrap());
    let unavailable = TcpListener::bind("127.0.0.1:0").unwrap();
    rejected(
        &unavailable.local_addr().unwrap().to_string(),
        "one.test",
        "PostgreSQL startup check timed out",
    );
    let cluster = Cluster::for_binary();
    let mut admin = connect(&cluster.primary()).await.unwrap();
    sqlx::raw_sql(
        "CREATE ROLE fedis_migrator LOGIN;
         CREATE ROLE fedis_runtime LOGIN PASSWORD 'synthetic-secret';
         CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;",
    )
    .execute(&mut admin)
    .await
    .unwrap();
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
        sqlx::query_scalar::<_, String>("SELECT row_to_json(m)::text FROM fedis._sqlx_migrations m")
    };
    let before = history().fetch_all(&mut admin).await.unwrap();
    let mut server = start(&primary, domain);
    let deadline = Instant::now() + LIMIT;
    let mut socket = loop {
        if let Ok(stream) = TcpStream::connect(HTTP) {
            break stream;
        }
        assert!(server.0.try_wait().unwrap().is_none());
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(10));
    };
    socket.set_read_timeout(Some(LIMIT)).unwrap();
    socket
        .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200 "));
    assert!(response.ends_with("\r\n\r\nOK"));
    drop(server);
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
         VALUES (2, 'future', true, 'future', 0)",
        "DELETE FROM fedis._sqlx_migrations WHERE version = 2;
         UPDATE fedis._sqlx_migrations SET success = false",
        "UPDATE fedis._sqlx_migrations SET success = true, checksum = 'changed'",
        "DELETE FROM fedis._sqlx_migrations",
    ] {
        sqlx::raw_sql(change).execute(&mut admin).await.unwrap();
        rejected(&primary, domain, "incompatible PostgreSQL migration history");
    }
}
