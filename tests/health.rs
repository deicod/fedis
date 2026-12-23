use std::{net::SocketAddr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    time::timeout,
};

async fn request(addr: SocketAddr, method: &str, path: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

#[tokio::test]
async fn only_health_is_available_without_a_database() {
    timeout(Duration::from_secs(10), async {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, shutdown) = oneshot::channel();
        // Accept TCP connections but never answer the database handshake.
        let stalled = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let options = sqlx::postgres::PgConnectOptions::new_without_pgpass()
            .host("127.0.0.1")
            .port(stalled.local_addr().unwrap().port())
            .username("fedis_runtime")
            .password("synthetic-secret");
        let pool = sqlx::PgPool::connect_lazy_with(options);
        let server = tokio::spawn(fedis::serve(
            listener,
            pool,
            "one.test".into(),
            async move {
                shutdown.await.unwrap();
            },
        ));

        let ready = tokio::spawn(request(addr, "GET", "/ready"));
        let _connection = stalled.accept().await.unwrap();
        let response = request(addr, "GET", "/health").await;
        assert!(!ready.is_finished());
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(headers.starts_with("HTTP/1.1 200 "));
        assert!(
            headers
                .lines()
                .any(|line| line.eq_ignore_ascii_case("content-type: text/plain; charset=utf-8"))
        );
        assert_eq!(body, "OK");
        assert!(ready.await.unwrap().starts_with("HTTP/1.1 503 "));
        let response = request(addr, "GET", "/api/v2/instance").await;
        assert!(response.starts_with("HTTP/1.1 503 "));
        assert!(!response.contains("synthetic-secret"));
        assert!(
            request(addr, "POST", "/oauth/revoke")
                .await
                .starts_with("HTTP/1.1 400 ")
        );
        assert!(
            request(addr, "GET", "/oauth/authorize")
                .await
                .starts_with("HTTP/1.1 400 ")
        );
        assert!(
            request(addr, "GET", "/.well-known/oauth-authorization-server")
                .await
                .starts_with("HTTP/1.1 503 ")
        );
        for path in [
            "/health",
            "/ready",
            "/api/v1/instance",
            "/api/v2/instance",
            "/.well-known/oauth-authorization-server",
        ] {
            for method in ["POST", "HEAD"] {
                let response = request(addr, method, path).await;
                assert!(response.starts_with("HTTP/1.1 405 "));
                assert!(
                    response
                        .lines()
                        .any(|line| line.eq_ignore_ascii_case("allow: GET"))
                );
            }
        }
        stop.send(()).unwrap();
        server.await.unwrap().unwrap();
    })
    .await
    .expect("health requests and graceful shutdown timed out");
}

#[tokio::test]
async fn reject_unconfigured_non_loopback_listener() {
    let listener = TcpListener::bind("0.0.0.0:0").await.unwrap();
    let pool =
        sqlx::PgPool::connect_lazy_with(sqlx::postgres::PgConnectOptions::new_without_pgpass());
    let error = fedis::serve(listener, pool, "one.test".into(), async {})
        .await
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
}
