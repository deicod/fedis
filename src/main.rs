use fedis::{config, database};

use std::{env, ffi::OsString, process::ExitCode};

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

fn run() -> Result<(), &'static str> {
    let command = parse(env::args_os().skip(1))?;
    match command {
        Command::Help => println!(
            "{USAGE}\n\nBoth migrate and serve require FEDIS_DOMAIN and DATABASE_URL.\nmigrate initializes the database and binds the domain. serve is not implemented yet."
        ),
        Command::Version => println!("fedis {}", fedis::VERSION),
        Command::Migrate | Command::Serve => {
            let domain = env::var("FEDIS_DOMAIN").ok();
            let database = env::var("DATABASE_URL").ok();
            let (domain, url) = config::validate(domain.as_deref(), database.as_deref())?;
            if matches!(command, Command::Serve) {
                return Err("serve is not implemented yet");
            }
            // SQLx can otherwise route credentials to an address outside the URL.
            if env::var_os("PGHOSTADDR").is_some() {
                return Err("unset PGHOSTADDR before migration");
            }
            let options = url.parse().map_err(|_| "invalid DATABASE_URL")?;
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| "could not start Tokio")?
                .block_on(database::migrate(&options, domain))?;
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
