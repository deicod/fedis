use super::{Channel, Connection, Delivery, POLL, Reader, Router, Writer, routing::WAIT};
use crate::Instance;
use axum::{
    extract::{
        Path, RawQuery, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode, header},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
};
use futures_util::{Sink, SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, Ordering},
};
use tokio::{
    sync::{Mutex, OnceCell, mpsc, oneshot},
    task::JoinSet,
    time::{Duration, Instant, MissedTickBehavior, interval_at, timeout},
};

/// As often as Mastodon's `streaming/index.js`. Proxies commonly end a
/// connection that has been quiet for a minute.
const PING: Duration = Duration::from_secs(30);

#[derive(Clone, Default)]
pub(crate) struct Service(Arc<OnceCell<Running>>);

struct Running {
    router: Weak<Router>,
    _reader: JoinSet<()>,
}

impl Service {
    // Start once before registering the first client. Only the reader owns a
    // persistent strong reference, so stopping the server ends idle writers.
    async fn router(&self, instance: &Instance) -> Result<Arc<Router>, StatusCode> {
        let running = self
            .0
            .get_or_try_init(|| async {
                let mut reader = Reader::start(instance.pool.clone(), instance.domain.clone())
                    .await
                    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
                let router = Arc::new(Router::new(instance.pool.clone(), instance.domain.clone()));
                let weak = Arc::downgrade(&router);
                let mut tasks = JoinSet::new();
                tasks.spawn(async move {
                    loop {
                        match reader.next().await {
                            Ok(update) => router.route(update).await,
                            Err(_) => tokio::time::sleep(POLL).await,
                        }
                    }
                });
                Ok::<_, StatusCode>(Running {
                    router: weak,
                    _reader: tasks,
                })
            })
            .await?;
        running
            .router
            .upgrade()
            .ok_or(StatusCode::SERVICE_UNAVAILABLE)
    }
}

fn channel(stream: &str, list: Option<&str>) -> Option<Channel> {
    match (stream, list) {
        ("user:notification", None) => Some(Channel::Notifications),
        ("user", None) => Some(Channel::Home),
        ("list", Some(value)) => {
            let id = value.parse::<i64>().ok()?;
            (id > 0 && id.to_string() == value).then_some(Channel::List(id))
        }
        _ => None,
    }
}

fn parameters(
    headers: &HeaderMap,
    query: &str,
    path: Option<&str>,
) -> Result<([u8; 32], Option<Channel>), StatusCode> {
    let bad = StatusCode::BAD_REQUEST;
    let mut stream = path.map(std::borrow::Cow::Borrowed);
    let mut list = None;
    let mut token = None;
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        let field = match name.as_ref() {
            "stream" => &mut stream,
            "list" => &mut list,
            "access_token" => &mut token,
            _ => continue,
        };
        if field.replace(value).is_some() {
            return Err(bad);
        }
    }
    let initial = match (stream, list) {
        (None, None) => None,
        (Some(name), id) => Some(channel(&name, id.as_deref()).ok_or(bad)?),
        _ => return Err(bad),
    };
    let protocol = headers.contains_key(header::SEC_WEBSOCKET_PROTOCOL);
    if protocol && path.is_some() {
        return Err(bad);
    }
    if headers.contains_key(header::AUTHORIZATION) {
        if token.is_some() || protocol {
            return Err(bad);
        }
        token = crate::verification::bearer(headers).map(Into::into);
    } else if protocol {
        if token.is_some()
            || headers
                .get_all(header::SEC_WEBSOCKET_PROTOCOL)
                .iter()
                .count()
                != 1
        {
            return Err(bad);
        }
        token = headers[header::SEC_WEBSOCKET_PROTOCOL]
            .to_str()
            .ok()
            .map(Into::into);
    }
    let token = token
        .filter(|t| t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    Ok((Sha256::digest(token.as_bytes()).into(), initial))
}

async fn connect(
    instance: &Instance,
    digest: [u8; 32],
    initial: Option<Channel>,
) -> Result<(Weak<Router>, Connection, Writer), StatusCode> {
    let router = instance.live.router(instance).await?;
    let (id, writer) = router
        .connect(digest)
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    if let Some(channel) = initial {
        router
            .subscribe(id, channel)
            .await
            .map_err(|_| StatusCode::FORBIDDEN)?;
    }
    Ok((Arc::downgrade(&router), id, writer))
}

pub(crate) async fn events(
    State(instance): State<Instance>,
    Path(stream): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let (digest, initial) = parameters(
        &headers,
        query.as_deref().unwrap_or_default(),
        Some(if stream == "user/notification" {
            "user:notification"
        } else {
            &stream
        }),
    )?;
    let (_, _, writer) = connect(&instance, digest, initial).await?;
    let (tx, rx) = mpsc::channel(1);
    let monitor = tx.clone();
    let used = instance.uses.keep(instance.pool, digest);
    let mut shutdown = instance.shutdown;
    tokio::spawn(async move {
        tokio::select! {
            _ = shutdown.changed() => (),
            _ = monitor.closed() => (),
            _ = used => (),
            _ = writer.run(async move |d| write_event(&tx,d).await) => (),
        }
    });
    Ok(Sse::new(body(rx))
        .keep_alive(KeepAlive::default().text("heartbeat"))
        .into_response())
}

type Pending = (Event, oneshot::Sender<()>);

async fn write_event(tx: &mpsc::Sender<Pending>, d: Delivery) -> Result<(), ()> {
    let (ack, accepted) = oneshot::channel();
    let event = Event::default().event(d.event).data(d.payload);
    tx.send((event, ack)).await.map_err(|_| ())?;
    accepted.await.map_err(|_| ())
}

// Keep the writer's timeout and authorization checks running until Hyper
// actually polls the body. Never yield an event whose write was canceled.
fn body(
    rx: mpsc::Receiver<Pending>,
) -> impl futures_util::Stream<Item = Result<Event, std::convert::Infallible>> {
    futures_util::stream::unfold(rx, |mut rx| async move {
        let (event, ack) = rx.recv().await?;
        ack.send(()).ok()?;
        Some((Ok(event), rx))
    })
}

pub(crate) async fn upgrade(
    State(instance): State<Instance>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    let (digest, initial) = parameters(&headers, query.as_deref().unwrap_or_default(), None)?;
    let ws = if let Some(protocol) = headers.get(header::SEC_WEBSOCKET_PROTOCOL) {
        ws.protocols([protocol
            .to_str()
            .map_err(|_| StatusCode::BAD_REQUEST)?
            .to_owned()])
    } else {
        ws
    };
    let (weak, id, writer) = connect(&instance, digest, initial).await?;
    let used = instance.uses.keep(instance.pool, digest);
    Ok(ws
        .read_buffer_size(4096)
        .max_frame_size(4096)
        .max_message_size(4096)
        .write_buffer_size(0)
        .max_write_buffer_size(257 * 1024)
        .on_upgrade(async move |socket| {
            tokio::select! { _ = session(socket, weak, id, writer) => (), _ = used => () }
        }))
}

#[derive(Deserialize)]
struct Command {
    r#type: String,
    stream: String,
    list: Option<String>,
}

/// Ping until the client has left the previous ping unanswered or takes no more.
async fn keep_alive(output: &Mutex<impl Sink<Message> + Unpin>, alive: &AtomicBool) {
    let mut beat = interval_at(Instant::now() + PING, PING);
    beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        beat.tick().await;
        if !alive.swap(false, Ordering::Relaxed) {
            return;
        }
        let ping = async {
            let mut output = output.lock().await;
            output.send(Message::Ping(Default::default())).await
        };
        if !matches!(timeout(WAIT, ping).await, Ok(Ok(()))) {
            return;
        }
    }
}

async fn session(socket: WebSocket, router: Weak<Router>, id: Connection, writer: Writer) {
    let (output, mut input) = socket.split();
    let output = Arc::new(Mutex::new(output));
    let alive = AtomicBool::new(true);
    let sink = output.clone();
    let send = writer.run(async move |d: Delivery| {
        let stream = match d.channel {
            Channel::Notifications => json!(["user:notification"]),
            Channel::Home => json!(["user"]),
            Channel::List(id) => json!(["list", id.to_string()]),
        };
        let frame = json!({"stream":stream,"event":d.event,"payload":d.payload}).to_string();
        if frame.len() > 256 * 1024 {
            return Err(());
        }
        let mut sink = sink.lock().await;
        sink.send(Message::Text(frame.into())).await.map_err(|_| ())
    });
    let receive = async {
        while let Some(Ok(message)) = input.next().await {
            alive.store(true, Ordering::Relaxed);
            let text = match message {
                Message::Text(text) => text,
                Message::Ping(_) | Message::Pong(_) => continue,
                _ => return,
            };
            let Ok(command) = serde_json::from_str::<Command>(&text) else {
                return;
            };
            let Some(channel) = channel(&command.stream, command.list.as_deref()) else {
                return;
            };
            let Some(router) = router.upgrade() else {
                return;
            };
            match command.r#type.as_str() {
                "subscribe" => {
                    if router.subscribe(id, channel).await.is_err() {
                        return;
                    }
                }
                "unsubscribe" => router.unsubscribe(id, channel),
                _ => return,
            }
        }
    };
    tokio::select! { _ = send => (), _ = receive => (), _ = keep_alive(&output, &alive) => () }
}

#[tokio::test]
async fn stalled_body_discards_canceled_delivery() {
    let (tx, rx) = mpsc::channel(1);
    let mut stream = Box::pin(body(rx));
    {
        let delivery = Delivery {
            channel: Channel::Home,
            event: "delete",
            payload: "42".into(),
        };
        let mut write = Box::pin(write_event(&tx, delivery));
        assert!(futures_util::poll!(&mut write).is_pending());
        assert_eq!(tx.capacity(), 0);
        // The writer cancels this future at its deadline or on revocation.
    }
    drop(tx);
    assert!(stream.next().await.is_none());
}

#[tokio::test(start_paused = true)]
async fn quiet_sockets_are_pinged() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let sink = futures_util::sink::unfold(tx, async |tx, ping| tx.send(ping).map(|()| tx));
    let (output, alive) = (Mutex::new(Box::pin(sink)), AtomicBool::new(true));
    let start = Instant::now();
    let answer = async {
        for beat in 1..=3 {
            assert_eq!(rx.recv().await, Some(Message::Ping(Default::default())));
            assert_eq!(start.elapsed(), PING * beat);
            alive.store(beat < 3, Ordering::Relaxed);
        }
        std::future::pending::<()>().await
    };
    tokio::select! { _ = keep_alive(&output, &alive) => (), _ = answer => () }
    // The third ping went unanswered.
    assert_eq!(start.elapsed(), PING * 4);

    // Somebody else holds the socket, because the client reads nothing.
    let _writing = output.lock().await;
    alive.store(true, Ordering::Relaxed);
    let start = Instant::now();
    keep_alive(&output, &alive).await;
    assert_eq!(start.elapsed(), PING + WAIT);
}
