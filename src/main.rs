mod config;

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
            "{USAGE}\n\nBoth migrate and serve require FEDIS_DOMAIN and DATABASE_URL.\nNeither action is implemented yet."
        ),
        Command::Version => println!("fedis {}", fedis::VERSION),
        Command::Migrate | Command::Serve => {
            let domain = env::var("FEDIS_DOMAIN").ok();
            let database = env::var("DATABASE_URL").ok();
            config::validate(domain.as_deref(), database.as_deref())?;
            return Err(if matches!(command, Command::Migrate) {
                "migrate is not implemented yet"
            } else {
                "serve is not implemented yet"
            });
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
