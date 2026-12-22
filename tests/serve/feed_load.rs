use super::*;
use futures_util::StreamExt;
use serde_json::Value;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

const POSTS: usize = 18;
type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

// The CLI always starts a worker. For the split case run just the HTTP
// library in a child with the same runtime and pool limit as the CLI.
async fn http_only(port: u16) {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(8)
        .connect(&format!(
            "postgres://fedis_runtime:synthetic-secret@127.0.0.1:{port}/postgres"
        ))
        .await
        .unwrap();
    fedis::serve(
        tokio::net::TcpListener::bind(HTTP).await.unwrap(),
        pool,
        "one.test".into(),
        std::future::pending(),
    )
    .await
    .unwrap();
}

async fn subscribe() -> Socket {
    connect_async(format!(
        "ws://{HTTP}/api/v1/streaming?stream=user&access_token={:064x}",
        1
    ))
    .await
    .unwrap()
    .0
}

async fn receive(mut socket: Socket, slow: bool) -> Vec<(String, Instant)> {
    let mut observed = vec![];
    for _ in 0..POSTS {
        if slow {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let frame = tokio::time::timeout(LIMIT, socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let now = Instant::now();
        let event: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        assert_eq!(event["event"], "update");
        let post: Value = serde_json::from_str(event["payload"].as_str().unwrap()).unwrap();
        observed.push((post["id"].as_str().unwrap().to_owned(), now));
    }
    observed
}

fn publish(i: usize) -> String {
    status_http::send(
        "/api/v1/statuses",
        2,
        &format!("status=burst{i}{}&visibility=private", "x".repeat(256)),
        &format!("burst{i}"),
    )["id"]
        .as_str()
        .unwrap()
        .into()
}

fn page(key: u8) -> Vec<String> {
    home("", key, 200)
        .1
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap().into())
        .collect()
}

fn rss(pid: u32) -> usize {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    status
        .lines()
        .find_map(|s| s.strip_prefix("VmRSS:"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

fn report(name: &str, mut delays: Vec<Duration>) {
    delays.sort();
    let n = delays.len();
    println!(
        "{name} n={n} p50={:?} p95={:?} max={:?}",
        delays[n.div_ceil(2) - 1],
        delays[(95 * n).div_ceil(100) - 1],
        delays[n - 1]
    );
}

async fn replay(split: bool) {
    let (cluster, server, mut admin, [alice, bob, carol]) = local_accounts().await;
    let address = cluster.address(5432);
    let (api, worker) = if split {
        drop(server);
        let child = Command::new(std::env::current_exe().unwrap())
            .env_clear()
            .env(
                "FEDIS_TEST_FEED_DB_PORT",
                address.strip_prefix("127.0.0.1:").unwrap(),
            )
            .args(["--ignored", "--exact", "feed_load::burst"])
            .spawn()
            .unwrap();
        (
            wait_for_server(Server(child)),
            Some(start_role(&address, "one.test", "worker")),
        )
    } else {
        (server, None)
    };
    grant(&mut admin, alice, 1, "read").await;
    grant(&mut admin, bob, 2, "write").await;
    grant(&mut admin, carol, 3, "read").await;
    sqlx::raw_sql("INSERT INTO fedis.account_ids SELECT i,'https://one.test/users/f'||i FROM generate_series(70000,71022) i;
        INSERT INTO fedis.accounts(id,kind,username) SELECT i,'local','f'||i FROM generate_series(70000,71022) i")
        .execute(&mut admin).await.unwrap();
    let follows = sqlx::query(
        "INSERT INTO fedis.local_follows(follower,followed,active)
        SELECT id,$1,true FROM fedis.accounts WHERE id BETWEEN 70000 AND 71022 OR id=$2",
    )
    .bind(bob)
    .bind(alice)
    .execute(&mut admin)
    .await
    .unwrap();
    assert_eq!(follows.rows_affected(), 1024);
    let mut readers = vec![];
    for slow in [false, false, true, true] {
        readers.push((slow, tokio::spawn(receive(subscribe().await, slow))));
    }
    let start = Instant::now();
    let writer = tokio::task::spawn_blocking(|| {
        let sent: Vec<_> = (0..POSTS).map(|i| (Instant::now(), publish(i))).collect();
        (sent, Instant::now())
    });
    let feeds = tokio::task::spawn_blocking(|| {
        (0..32)
            .map(|_| {
                let before = Instant::now();
                page(1);
                before.elapsed()
            })
            .collect()
    });
    let (mut depth, mut age, mut memory) = (0, 0, 0);
    loop {
        assert!(start.elapsed() < Duration::from_secs(30));
        let done = writer.is_finished();
        let (pending, ms): (i64, i64) = sqlx::query_as(
            "SELECT count(*), coalesce(ceil(extract(epoch FROM
                 statement_timestamp()-min(run_at))*1000),0)::bigint
             FROM fedis.jobs WHERE kind IN ('home','expand')",
        )
        .fetch_one(&mut admin)
        .await
        .unwrap();
        depth = depth.max(pending);
        age = age.max(ms);
        memory = memory.max(rss(api.0.id()) + worker.as_ref().map_or(0, |w| rss(w.0.id())));
        if done && pending == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let drained = Instant::now();
    let (sent, last) = writer.await.unwrap();
    println!(
        "split={split} burst={:?} jobs={depth} age_ms={age} drain={:?} rss_kib={memory}",
        last - start,
        drained - last
    );
    report("home", feeds.await.unwrap());
    let mut live = [vec![], vec![]];
    for (slow, reader) in readers {
        for ((id, received), (before, expected)) in reader.await.unwrap().into_iter().zip(&sent) {
            assert_eq!(id, *expected);
            live[usize::from(slow)].push(received.duration_since(*before));
        }
    }
    let [fast, slow] = live;
    report("fast", fast);
    report("slow", slow);
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT pull FROM fedis.home_authors WHERE author=$1")
            .bind(bob)
            .fetch_one(&mut admin)
            .await
            .unwrap()
    );
    let remaining: Vec<(String, i64)> =
        sqlx::query_as("SELECT kind, count(*) FROM fedis.jobs GROUP BY kind")
            .fetch_all(&mut admin)
            .await
            .unwrap();
    println!("pending after burst: {remaining:?}");
    // Miss one publication, reconnect before refetching both views.
    let missed = publish(POSTS);
    let _reconnected = subscribe().await;
    let expected: Vec<_> = std::iter::once(missed)
        .chain(sent.into_iter().rev().map(|(_, id)| id))
        .collect();
    assert_eq!(page(1), expected);
    assert!(page(3).is_empty());
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19, Linux /proc and free loopback port 8080"]
async fn burst() {
    if let Ok(port) = std::env::var("FEDIS_TEST_FEED_DB_PORT") {
        return http_only(port.parse().unwrap()).await;
    }
    let _port = HTTP_PORT.lock().await;
    replay(false).await;
    replay(true).await;
}

mod remote;
