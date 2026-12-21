// Isolated transport experiment. No credentials, real posts or production routes.
use axum::{
    Router,
    extract::{State, WebSocketUpgrade, ws::Message},
    routing::get,
};
use futures_util::{StreamExt, stream};
use sqlx::{Connection, PgConnection, postgres::PgListener};
use std::{
    env, fs,
    time::{Duration, Instant},
};
use tokio::{
    net::TcpListener,
    sync::{broadcast, mpsc},
    time::timeout,
};
use tokio_tungstenite::{connect_async_with_config, tungstenite::protocol::WebSocketConfig};

const DATABASE: &str = "postgres://postgres@127.0.0.1/postgres?sslmode=disable";
const PORT: usize = 18000;
const PORTS: usize = 20;
const ROUNDS: usize = 3;

fn frame(id: i64) -> String {
    let mut text =
        r#"{"stream":["public"],"event":"update","payload":"{\"id\":\"ID\",\"content\":\""#
            .replace("ID", &id.to_string());
    let tail = r#"\"}"}"#;
    text.push_str(&"x".repeat(1024 - text.len() - tail.len()));
    text.push_str(tail);
    text
}

// All test clients subscribe to the same synthetic public feed.
async fn upgrade(
    State(bus): State<broadcast::Sender<Message>>,
    ws: WebSocketUpgrade,
) -> axum::response::Response {
    ws.read_buffer_size(2048).write_buffer_size(0).max_write_buffer_size(8192)
        .on_upgrade(move |mut socket| async move {
            let mut events = bus.subscribe();
            if socket.send(Message::Text("ready".into())).await.is_err() { return; }
            loop {
                tokio::select! {
                    event = events.recv() => {
                        let Ok(message) = event else { break };
                        if !matches!(timeout(Duration::from_secs(10), socket.send(message)).await, Ok(Ok(()))) {
                            break;
                        }
                    }
                    _ = socket.recv() => break, // No client messages in this fixture.
                }
            }
        })
}

async fn node(index: usize) {
    let mut listener = PgListener::connect(DATABASE).await.unwrap();
    listener.listen("changed").await.unwrap();
    let mut reader = PgConnection::connect(DATABASE).await.unwrap();
    let mut cursor: i64 =
        sqlx::query_scalar("SELECT pos FROM head").fetch_one(&mut reader).await.unwrap();
    let (bus, _) = broadcast::channel(4);
    // Several ports avoid exhausting the ephemeral port range on loopback.
    for offset in (index..PORTS).step_by(2) {
        let socket = TcpListener::bind(("127.0.0.1", (PORT + offset) as u16)).await.unwrap();
        let routes = Router::new().route("/", get(upgrade)).with_state(bus.clone());
        tokio::spawn(async move { axum::serve(socket, routes).await.unwrap() });
    }
    fs::write(format!("/tmp/node{index}"), std::process::id().to_string()).unwrap();
    loop {
        let cause = match timeout(Duration::from_secs(1), listener.try_recv()).await {
            Ok(Ok(Some(_))) => "signal",
            Ok(Ok(None)) => "reconnect",
            Ok(Err(err)) => panic!("{err}"),
            Err(_) => "timer",
        };
        let rows: Vec<i64> =
            sqlx::query_scalar("SELECT pos FROM batches WHERE pos > $1 ORDER BY pos LIMIT 32")
                .bind(cursor)
                .fetch_all(&mut reader)
                .await
                .unwrap();
        for pos in rows {
            assert_eq!(pos, cursor + 1);
            let receivers = bus.send(Message::Text(frame(pos).into())).unwrap_or(0);
            println!("node={index} batch={pos} cause={cause} receivers={receivers}");
            cursor = pos;
        }
    }
}

fn server_rss() -> u64 {
    (0..2)
        .map(|i| {
            let pid = fs::read_to_string(format!("/tmp/node{i}")).unwrap();
            let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
            status
                .lines()
                .find(|line| line.starts_with("VmRSS:"))
                .unwrap()
                .split_whitespace()
                .nth(1)
                .unwrap()
                .parse::<u64>()
                .unwrap()
        })
        .sum()
}

async fn load(count: usize) {
    let mut db = PgConnection::connect(DATABASE).await.unwrap();
    let expected = (1..=ROUNDS).map(|i| frame(i as i64)).collect::<Vec<_>>();
    let (tx, mut rx) = mpsc::channel(4096);
    println!("baseline two servers KiB={}", server_rss());
    let started = Instant::now();
    stream::iter(0..count)
        .for_each_concurrent(256, |i| {
            let tx = tx.clone();
            async move {
                let url = format!("ws://127.0.0.1:{}/", PORT + i % PORTS);
                let config = WebSocketConfig::default().read_buffer_size(2048).write_buffer_size(0);
                let (mut client, _) =
                    connect_async_with_config(url, Some(config), true).await.unwrap();
                assert_eq!(client.next().await.unwrap().unwrap().to_text().unwrap(), "ready");
                tokio::spawn(async move {
                    for round in 0..ROUNDS {
                        let msg = client.next().await.unwrap().unwrap();
                        tx.send((round, msg, Instant::now())).await.unwrap();
                    }
                    // Keep the socket open through the final server memory sample.
                    let _ = client.next().await;
                });
            }
        })
        .await;
    drop(tx);
    println!("open={count} connect={:?} idle two servers KiB={}", started.elapsed(), server_rss());
    let sessions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
         WHERE backend_type = 'client backend' AND pid <> pg_backend_pid()",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    assert_eq!(sessions, 4);
    println!("database sessions excluding publisher={sessions}");

    for (round, body) in expected.iter().enumerate() {
        let start = Instant::now();
        sqlx::query(
            "WITH next AS (UPDATE head SET pos = pos + 1 RETURNING pos)
                     INSERT INTO batches SELECT pos FROM next",
        )
        .execute(&mut db)
        .await
        .unwrap();
        if round != 1 {
            sqlx::query("NOTIFY changed").execute(&mut db).await.unwrap();
        }
        let mut times = Vec::with_capacity(count);
        for _ in 0..count {
            let (index, msg, received) = rx.recv().await.unwrap();
            assert_eq!(index, round);
            assert_eq!(msg.to_text().unwrap(), body);
            times.push(received.duration_since(start));
        }
        times.sort_unstable();
        println!(
            "batch={} verified={} p50={:?} p95={:?} last={:?} servers KiB={}",
            round + 1,
            count,
            times[count / 2],
            times[count * 95 / 100],
            times[count - 1],
            server_rss()
        );
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() {
    let n: usize = env::args().nth(2).unwrap().parse().unwrap();
    if env::args().nth(1).as_deref() == Some("node") {
        node(n).await;
    } else {
        timeout(Duration::from_secs(180), load(n)).await.unwrap();
    }
}
