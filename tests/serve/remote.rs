use super::*;
use http_body_util::{BodyExt, Full};
use hyper::{
    Request, Response,
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer},
};

const PEERS: usize = 12;
type Receipts = Arc<Mutex<HashMap<(String, String), Instant>>>;

async fn accept(
    request: Request<Incoming>,
    receipts: Receipts,
) -> Result<Response<Full<Bytes>>, std::io::Error> {
    let host = request.headers()["host"].to_str().unwrap().to_string();
    let body = request.into_body().collect().await.unwrap().to_bytes();
    let now = Instant::now();
    let doc: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(doc["type"], "Create");
    let id = doc["object"]["id"]
        .as_str()
        .unwrap()
        .rsplit('/')
        .next()
        .unwrap()
        .to_owned();
    assert!(
        receipts
            .lock()
            .unwrap()
            .insert((host.clone(), id), now)
            .is_none()
    );
    if host == "p0.test" {
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    Ok(Response::builder()
        .status(202)
        .body(Full::new(Bytes::new()))
        .unwrap())
}

async fn replay_remote(split: bool) {
    let (cluster, server, mut db, [alice, bob, _]) = local_accounts().await;
    drop(server);
    grant(&mut db, alice, 1, "read").await;
    grant(&mut db, bob, 2, "write").await;
    let hosts: Vec<_> = (0..PEERS).map(|i| format!("p{i}.test")).collect();
    for host in &hosts {
        sqlx::query(
            "SELECT fedis.cache_actor('https://'||$1||'/users/remote','remote',$1,
        'key','pem','https://'||$1||'/inbox',NULL)",
        )
        .bind(host)
        .execute(&mut db)
        .await
        .unwrap();
    }
    let follows = sqlx::query(
        "INSERT INTO fedis.local_follows(follower,followed,active)
        SELECT id,$1,true FROM fedis.accounts WHERE kind='remote' OR id=$2",
    )
    .bind(bob)
    .bind(alice)
    .execute(&mut db)
    .await
    .unwrap();
    assert_eq!(follows.rows_affected() as usize, PEERS + 1);

    let cert = rcgen::generate_simple_self_signed(hosts.clone()).unwrap();
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), cert.cert.der()).unwrap();
    let key = PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der());
    let tls = TlsAcceptor::from(Arc::new(
        ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert.cert.der().clone()], key.into())
            .unwrap(),
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let receipts = Receipts::default();
    let log = receipts.clone();
    let sink = tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let tls = tls.clone();
            let log = log.clone();
            tokio::spawn(async move {
                let stream = tls.accept(stream).await.unwrap();
                let service = service_fn(move |request| accept(request, log.clone()));
                http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await
                    .unwrap();
            });
        }
    });
    let state = tempfile::tempdir().unwrap();
    let ready = state.path().join("ready");
    let launch = |role: &str| {
        Server(
            Command::new(std::env::var_os("FEDIS_TEST_LIB").unwrap())
                .env_clear()
                .env("BURST_ROLE", role)
                .env("BURST_READY", &ready)
                .env(
                    "BURST_DB",
                    cluster.address(5432).strip_prefix("127.0.0.1:").unwrap(),
                )
                .env("BURST_SINK", port.to_string())
                .env("BURST_CERT", file.path())
                .args([
                    "--ignored",
                    "--nocapture",
                    "--exact",
                    "outbound::tests::delivery_role",
                ])
                .spawn()
                .unwrap(),
        )
    };
    let api = wait_for_server(launch(if split { "http" } else { "combined" }));
    let worker = split.then(|| launch("worker"));
    let memory = || rss(api.0.id()) + worker.as_ref().map_or(0, |w| rss(w.0.id()));
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ready.exists() {
        assert!(Instant::now() < deadline, "worker startup timed out");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    let idle = memory();
    let mut peak = idle;
    let start = Instant::now();
    let writer = tokio::task::spawn_blocking(|| {
        let sent: Vec<_> = (0..POSTS).map(|i| (Instant::now(), publish(i))).collect();
        (sent, Instant::now())
    });
    let reader = tokio::task::spawn_blocking(|| {
        (0..64)
            .map(|_| {
                let before = Instant::now();
                page(1);
                let latency = before.elapsed();
                sleep(Duration::from_millis(40));
                latency
            })
            .collect()
    });
    let mut drained = None;
    loop {
        let done = writer.is_finished();
        let jobs: Vec<(String, i64)> =
            sqlx::query_as("SELECT kind,count(*) FROM fedis.jobs GROUP BY kind")
                .fetch_all(&mut db)
                .await
                .unwrap();
        peak = peak.max(memory());
        if done && jobs.is_empty() {
            drained.get_or_insert_with(Instant::now);
            if reader.is_finished() {
                break;
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "pending {jobs:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (sent, last) = writer.await.unwrap();
    println!(
        "split={split} idle={idle} peak={peak} burst={:?} drain={:?}",
        last - start,
        drained.unwrap() - last
    );
    report("home", reader.await.unwrap());
    let outcomes: Vec<(String, i32, i64)> = sqlx::query_as(
        "SELECT outcome,attempts,count(*) FROM fedis.deliveries GROUP BY outcome,attempts",
    )
    .fetch_all(&mut db)
    .await
    .unwrap();
    println!("outcomes {outcomes:?}");
    assert_eq!(outcomes, [("sent".to_string(), 1, (POSTS * PEERS) as i64)]);
    assert_eq!(
        page(1),
        sent.iter()
            .rev()
            .map(|(_, id)| id.clone())
            .collect::<Vec<_>>()
    );
    sink.abort();
    let log = receipts.lock().unwrap();
    assert_eq!(log.len(), POSTS * PEERS);
    let mut healthy = vec![];
    for (before, id) in sent {
        for host in &hosts {
            let delay = log[&(host.clone(), id.clone())] - before;
            if host != "p0.test" {
                healthy.push(delay);
            }
        }
    }
    report("healthy", healthy);
}

#[tokio::test]
#[ignore = "requires FEDIS_TEST_LIB, Docker postgres:19, Linux /proc and free loopback port 8080"]
async fn burst() {
    let _guard = HTTP_PORT.lock().await;
    replay_remote(false).await;
    replay_remote(true).await;
}
