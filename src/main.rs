mod admin;
use fedis::{config, database};

use std::{env, ffi::OsString, net::SocketAddr, process::ExitCode, time::Duration};

const USAGE: &str = "Usage: fedis <migrate|serve|worker|admin|--help|--version>";
enum Command {
    Help,
    Version,
    Migrate,
    Serve,
    Worker,
    Admin(admin::Action),
}

fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Command, &'static str> {
    let arg = args.next().ok_or(USAGE)?;
    if arg == "admin" {
        return admin::parse(args).map(Command::Admin);
    }
    if args.next().is_some() {
        return Err(USAGE);
    }
    match arg.to_str() {
        Some("--help" | "-h" | "help") => Ok(Command::Help),
        Some("--version" | "-V" | "version") => Ok(Command::Version),
        Some("migrate") => Ok(Command::Migrate),
        Some("serve") => Ok(Command::Serve),
        Some("worker") => Ok(Command::Worker),
        _ => Err(USAGE),
    }
}

async fn serve(
    pool: sqlx::PgPool,
    domain: String,
    address: Option<SocketAddr>,
) -> Result<(), &'static str> {
    // Register before publishing the listener so even an immediate SIGTERM drains.
    #[cfg(unix)]
    let terminate = {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).map_err(|_| "could not register SIGTERM")?;
        async move { term.recv().await }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    let listener = if let Some(address) = address {
        Some(
            tokio::net::TcpListener::bind(address)
                .await
                .map_err(|_| "could not bind HTTP listener")?,
        )
    } else {
        None
    };
    let (stop, mut shutdown) = tokio::sync::watch::channel(false);
    let worker = fedis::run_worker(pool.clone(), domain.clone(), shutdown.clone());
    let http_pool = pool.clone();
    let monitor = fedis::observe::monitor(pool.clone(), domain.clone(), address.is_none());
    let server = async move {
        if let Some(listener) = listener {
            fedis::serve(listener, http_pool, domain, async move {
                let _ = shutdown.changed().await;
            })
            .await
            .map_err(|_| "HTTP server failed")?;
        }
        Ok(())
    };
    let services = async {
        tokio::try_join!(server, worker)?;
        Ok(())
    };
    tokio::pin!(services);
    tokio::select! {
        result = &mut services => return result,
        () = monitor => unreachable!(),
        _ = terminate => {}
    }

    // Reserve time for pool closure and process teardown inside the ten seconds.
    let start = tokio::time::Instant::now();
    let _ = stop.send(true);
    let drained = tokio::time::timeout_at(start + Duration::from_secs(8), services).await;
    tokio::time::timeout_at(start + Duration::from_secs(9), pool.close())
        .await
        .map_err(|_| "PostgreSQL shutdown timed out")?;
    drained.map_err(|_| "service shutdown timed out")?
}

fn run() -> Result<(), &'static str> {
    let command = parse(env::args_os().skip(1))?;
    match command {
        Command::Help => println!(
            "{USAGE}\n\n{}\n\nAll commands above require FEDIS_DOMAIN and DATABASE_URL.\nmigrate initializes the database and binds the domain. serve checks the database and serves /health and /ready on FEDIS_LISTEN_ADDR (default 127.0.0.1:8080). serve also runs background jobs. worker runs only background jobs. admin requires a separate operator login.",
            admin::HELP
        ),
        Command::Version => println!("fedis {}", fedis::VERSION),
        Command::Migrate | Command::Serve | Command::Worker | Command::Admin(_) => {
            let domain = env::var("FEDIS_DOMAIN").ok();
            let database = env::var("DATABASE_URL").ok();
            let (domain, url) = config::validate(domain.as_deref(), database.as_deref())?;
            // SQLx can otherwise route credentials to an address outside the URL.
            if env::var_os("PGHOSTADDR").is_some() {
                return Err("unset PGHOSTADDR before connecting");
            }
            let address = matches!(command, Command::Serve)
                .then(config::listen_addr)
                .transpose()?;
            let options = url.parse().map_err(|_| "invalid DATABASE_URL")?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| "could not start Tokio")?;
            let result = runtime.block_on(async {
                if matches!(command, Command::Migrate) {
                    return database::migrate(&options, domain).await;
                }
                if let Command::Admin(action) = command {
                    return admin::run(database::connect(&options).await?, domain, action).await;
                }
                let pool = sqlx::postgres::PgPoolOptions::new()
                    .max_connections(8)
                    .connect_lazy_with(options);
                tokio::time::timeout(Duration::from_secs(3), database::check(&pool, domain))
                    .await
                    .map_err(|_| "PostgreSQL startup check timed out")??;
                serve(pool, domain.to_owned(), address).await
            });
            // A blocking resolver task can outlive a cancelled database connection.
            runtime.shutdown_background();
            result?;
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    if env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--image-child")) {
        return fedis::media::images::child();
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
