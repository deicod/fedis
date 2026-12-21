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
        let server = tokio::spawn(fedis::serve(listener, async move {
            shutdown.await.unwrap();
        }));

        let response = request(addr, "GET", "/health").await;
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(headers.starts_with("HTTP/1.1 200 "));
        assert!(
            headers
                .lines()
                .any(|line| line.eq_ignore_ascii_case("content-type: text/plain; charset=utf-8"))
        );
        assert_eq!(body, "OK");
        assert!(
            request(addr, "GET", "/ready")
                .await
                .starts_with("HTTP/1.1 404 ")
        );
        for method in ["POST", "HEAD"] {
            let response = request(addr, method, "/health").await;
            assert!(response.starts_with("HTTP/1.1 405 "));
            assert!(
                response
                    .lines()
                    .any(|line| line.eq_ignore_ascii_case("allow: GET"))
            );
        }

        stop.send(()).unwrap();
        server.await.unwrap().unwrap();
    })
    .await
    .expect("health requests and graceful shutdown timed out");
}
