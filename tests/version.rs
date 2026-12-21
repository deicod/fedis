use std::process::Command;

#[test]
fn version_matches_package_without_configuration() {
    let output = Command::new(env!("CARGO_BIN_EXE_fedis"))
        .env_clear()
        .arg("--version")
        .output()
        .unwrap();

    assert!(output.status.success());
    assert_eq!(
        output.stdout,
        concat!("fedis ", env!("CARGO_PKG_VERSION"), "\n").as_bytes()
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn version_rejects_extra_arguments() {
    let output = Command::new(env!("CARGO_BIN_EXE_fedis"))
        .env_clear()
        .args(["--version", "extra"])
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}
