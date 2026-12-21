use std::process::ExitCode;

fn main() -> ExitCode {
    if std::env::args_os().skip(1).eq(["--version"]) {
        println!("fedis {}", fedis::VERSION);
        ExitCode::SUCCESS
    } else {
        eprintln!("Usage: fedis --version");
        ExitCode::FAILURE
    }
}
