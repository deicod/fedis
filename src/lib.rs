pub mod config;
pub mod database;

use axum::{
    Router,
    http::{StatusCode, header},
    routing::get,
};
use std::io;
use tokio::net::TcpListener;

/// Fedis package version embedded at build time.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Serve process health on a pre-bound loopback listener until shutdown.
pub async fn serve(
    listener: TcpListener,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    if !listener.local_addr()?.ip().is_loopback() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a loopback listener",
        ));
    }

    // Axum otherwise handles HEAD implicitly and advertises it in Allow.
    let reject = || async { (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "GET")]) };
    let health = get(|| async { "OK" }).head(reject).fallback(reject);
    let app = Router::new().route("/health", health);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
}
