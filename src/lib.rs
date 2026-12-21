pub mod config;
pub mod database;

use axum::{
    Router,
    http::{StatusCode, header},
    routing::get,
};
use std::{io, time::Duration};
use tokio::net::TcpListener;

/// Fedis package version embedded at build time.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Serve process health and database readiness on a pre-bound loopback listener until shutdown.
pub async fn serve(
    listener: TcpListener,
    pool: sqlx::PgPool,
    domain: String,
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
    let ready = get(move || async move {
        // Leave room in the one-second budget for sending the HTTP response.
        match tokio::time::timeout(Duration::from_millis(950), database::check(&pool, &domain))
            .await
        {
            Ok(Ok(())) => StatusCode::OK,
            _ => StatusCode::SERVICE_UNAVAILABLE,
        }
    })
    .head(reject)
    .fallback(reject);
    let app = Router::new()
        .route("/health", health)
        .route("/ready", ready);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
}
