use fedis::{config, database};

use std::{env, ffi::OsString, process::ExitCode, time::Duration};

const USAGE: &str = "Usage: fedis <migrate|serve|--help|--version>";
enum Command {
    Help,
    Version,
    Migrate,
    Serve,
}

fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Command, &'static str> {
    let arg = args.next().ok_or(USAGE)?;
    if args.next().is_some() {
        return Err(USAGE);
    }
    match arg.to_str() {
        Some("--help" | "-h" | "help") => Ok(Command::Help),
        Some("--version" | "-V" | "version") => Ok(Command::Version),
        Some("migrate") => Ok(Command::Migrate),
        Some("serve") => Ok(Command::Serve),
        _ => Err(USAGE),
    }
}

async fn serve(pool: sqlx::PgPool, domain: String) -> Result<(), &'static str> {
    // Register before publishing the listener so even an immediate SIGTERM drains.
    #[cfg(unix)]
    let terminate = {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).map_err(|_| "could not register SIGTERM")?;
        async move { term.recv().await }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:8080")
        .await
        .map_err(|_| "could not bind 127.0.0.1:8080")?;
    let (stop, shutdown) = tokio::sync::oneshot::channel();
    let server = fedis::serve(listener, pool.clone(), domain, async move {
        let _ = shutdown.await;
    });
    tokio::pin!(server);
    tokio::select! {
        result = &mut server => return result.map_err(|_| "HTTP server failed"),
        _ = terminate => {}
    }

    // Reserve time for pool closure and process teardown inside the ten seconds.
    let start = tokio::time::Instant::now();
    let _ = stop.send(());
    let drained = tokio::time::timeout_at(start + Duration::from_secs(8), server).await;
    tokio::time::timeout_at(start + Duration::from_secs(9), pool.close())
        .await
        .map_err(|_| "PostgreSQL shutdown timed out")?;
    drained
        .map_err(|_| "HTTP shutdown timed out")?
        .map_err(|_| "HTTP server failed")
}

fn run() -> Result<(), &'static str> {
    let command = parse(env::args_os().skip(1))?;
    match command {
        Command::Help => println!(
            "{USAGE}\n\nBoth migrate and serve require FEDIS_DOMAIN and DATABASE_URL.\nmigrate initializes the database and binds the domain. serve checks the database and serves /health and /ready on 127.0.0.1:8080."
        ),
        Command::Version => println!("fedis {}", fedis::VERSION),
        Command::Migrate | Command::Serve => {
            let domain = env::var("FEDIS_DOMAIN").ok();
            let database = env::var("DATABASE_URL").ok();
            let (domain, url) = config::validate(domain.as_deref(), database.as_deref())?;
            // SQLx can otherwise route credentials to an address outside the URL.
            if env::var_os("PGHOSTADDR").is_some() {
                return Err("unset PGHOSTADDR before connecting");
            }
            let options = url.parse().map_err(|_| "invalid DATABASE_URL")?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| "could not start Tokio")?;
            let result = runtime.block_on(async {
                if matches!(command, Command::Migrate) {
                    return database::migrate(&options, domain).await;
                }
                let pool = sqlx::postgres::PgPoolOptions::new()
                    .max_connections(8)
                    .connect_lazy_with(options);
                tokio::time::timeout(Duration::from_secs(3), database::check(&pool, domain))
                    .await
                    .map_err(|_| "PostgreSQL startup check timed out")??;
                serve(pool, domain.to_owned()).await
            });
            // A blocking resolver task can outlive a cancelled database connection.
            runtime.shutdown_background();
            result?;
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
