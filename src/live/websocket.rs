use super::{Channel, Connection, Delivery, POLL, Reader, Router, Writer};
use crate::Instance;
use axum::{
    extract::{
        RawQuery, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::sync::{Arc, Weak};
use tokio::{sync::OnceCell, task::JoinSet};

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
        ("user", None) => Some(Channel::Home),
        ("list", Some(value)) => {
            let id = value.parse::<i64>().ok()?;
            (id > 0 && id.to_string() == value).then_some(Channel::List(id))
        }
        _ => None,
    }
}

fn parameters(headers: &HeaderMap, query: &str) -> Result<([u8; 32], Option<Channel>), StatusCode> {
    let bad = StatusCode::BAD_REQUEST;
    let mut stream = None;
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

pub(crate) async fn upgrade(
    State(instance): State<Instance>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    let (digest, initial) = parameters(&headers, query.as_deref().unwrap_or_default())?;
    let ws = if let Some(protocol) = headers.get(header::SEC_WEBSOCKET_PROTOCOL) {
        ws.protocols([protocol
            .to_str()
            .map_err(|_| StatusCode::BAD_REQUEST)?
            .to_owned()])
    } else {
        ws
    };
    let router = instance.live.router(&instance).await?;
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
    let weak = Arc::downgrade(&router);
    Ok(ws
        .read_buffer_size(4096)
        .max_frame_size(4096)
        .max_message_size(4096)
        .write_buffer_size(0)
        .max_write_buffer_size(257 * 1024)
        .on_upgrade(move |socket| session(socket, weak, id, writer)))
}

#[derive(Deserialize)]
struct Command {
    r#type: String,
    stream: String,
    list: Option<String>,
}

async fn session(socket: WebSocket, router: Weak<Router>, id: Connection, writer: Writer) {
    let (mut output, mut input) = socket.split();
    let send = writer.run(async move |d: Delivery| {
        let stream = match d.channel {
            Channel::Home => json!(["user"]),
            Channel::List(id) => json!(["list", id.to_string()]),
        };
        let frame = json!({"stream":stream,"event":d.event,"payload":d.payload}).to_string();
        if frame.len() > 256 * 1024 {
            return Err(());
        }
        output
            .send(Message::Text(frame.into()))
            .await
            .map_err(|_| ())
    });
    let receive = async move {
        while let Some(Ok(message)) = input.next().await {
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
    tokio::select! { _ = send => (), _ = receive => () }
}
