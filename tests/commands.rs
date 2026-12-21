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
fn actions_validate_before_reporting_unavailable() {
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
        let valid = (
            "DATABASE_URL",
            "postgresql://role:synthetic-secret@localhost/db",
        );
        assert_eq!(
            failure(run(&[action], &[domain, valid])),
            format!("{action} is not implemented yet\n")
        );
    }
}
