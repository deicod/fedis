use std::process::{Command, Output};

fn run(args: &[&str], settings: &[(&str, &str)]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fedis"))
        .env_clear()
        .args(args)
        .envs(settings.iter().copied())
        .output()
        .unwrap()
}

fn failure(output: Output) -> String {
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn help_needs_no_configuration() {
    for arg in ["--help", "-h", "help"] {
        let output = run(&[arg], &[]);
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        let help = String::from_utf8(output.stdout).unwrap();
        for word in [
            "migrate",
            "serve",
            "--version",
            "FEDIS_DOMAIN",
            "FEDIS_LISTEN_ADDR",
            "DATABASE_URL",
        ] {
            assert!(help.contains(word));
        }
    }
}

#[test]
fn reject_missing_unknown_and_extra_arguments() {
    for args in [
        &[][..],
        &["unknown"],
        &["serve", "extra"],
        &["migrate", "--url"],
        &["--help", "extra"],
    ] {
        assert!(failure(run(args, &[])).contains("Usage"));
    }
}

#[test]
fn actions_validate_before_running() {
    let domain = ("FEDIS_DOMAIN", "social.example");
    for action in ["migrate", "serve"] {
        assert!(failure(run(&[action], &[])).contains("FEDIS_DOMAIN"));
        assert!(failure(run(&[action], &[domain])).contains("DATABASE_URL"));
        let invalid = (
            "DATABASE_URL",
            "postgres://role:synthetic-secret@localhost:bad/db",
        );
        let message = failure(run(&[action], &[domain, invalid]));
        assert!(message.contains("DATABASE_URL"));
        assert!(!message.contains("synthetic-secret"));
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "postgresql://role:synthetic-secret@{}/db",
        listener.local_addr().unwrap()
    );
    let settings = [domain, ("DATABASE_URL", url.as_str())];
    for action in ["migrate", "serve"] {
        assert_eq!(
            failure(run(
                &[action],
                &[domain, settings[1], ("PGHOSTADDR", "127.0.0.1")]
            )),
            "unset PGHOSTADDR before connecting\n"
        );
    }
    drop(listener);
    assert_eq!(
        failure(run(&["migrate"], &settings)),
        "PostgreSQL connection failed\n"
    );
    let error = failure(run(&["serve"], &settings));
    assert!(matches!(
        error.as_str(),
        "PostgreSQL startup check timed out\n" | "PostgreSQL connection failed\n"
    ));
}

#[test]
fn serve_rejects_invalid_listen_address_before_connecting() {
    for address in ["", "synthetic-secret:8080", "127.0.0.1:0", "0.0.0.0:65536"] {
        let settings = [
            ("FEDIS_DOMAIN", "social.example"),
            ("DATABASE_URL", "postgres://role:password@127.0.0.1:1/db"),
            ("FEDIS_LISTEN_ADDR", address),
        ];
        assert_eq!(
            failure(run(&["serve"], &settings)),
            "FEDIS_LISTEN_ADDR must be an IP address with a nonzero port\n"
        );
    }
}
