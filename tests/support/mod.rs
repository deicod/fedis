use sqlx::postgres::{PgConnectOptions, PgSslMode};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};
use tempfile::TempDir;

pub fn options(directory: &Path) -> PgConnectOptions {
    PgConnectOptions::new_without_pgpass()
        .socket(directory)
        .port(5432)
        .username("postgres")
        .database("postgres")
        .password("synthetic-secret")
        .ssl_mode(PgSslMode::Disable)
}

// Only the private socket directory crosses the container boundary. All
// administrative commands run inside the newly created container by ID.
pub struct Cluster {
    id: String,
    directory: TempDir,
}

impl Cluster {
    pub fn start(major: u8) -> Self {
        let directory = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let sockets = directory.path().join("sockets");
        fs::create_dir(&sockets).unwrap();
        // Container postgres has a different uid. The parent stays private.
        fs::set_permissions(&sockets, fs::Permissions::from_mode(0o777)).unwrap();
        let id = docker(&[
            "run",
            "--rm",
            "-d",
            "--network=none",
            "--user=postgres",
            "--tmpfs=/tmp:size=512m,mode=1777",
            "--memory=1g",
            "--cpus=2",
            "-v",
            &format!("{}:/sockets", sockets.display()),
            "-e",
            "PGHOST=/sockets",
            "-e",
            "PGDATA=/tmp/primary",
            &format!("postgres:{major}"),
            "sleep",
            "300",
        ]);
        let cluster = Self {
            id: id.trim().to_owned(),
            directory,
        };
        cluster.run(
            r#"
            initdb --no-locale --encoding=UTF8 --auth-local=trust --auth-host=reject
            pg_ctl -o "-k /sockets -c listen_addresses=''" -l /tmp/primary.log -w start
        "#,
        );
        cluster
    }

    pub fn primary(&self) -> PgConnectOptions {
        options(&self.directory.path().join("sockets"))
    }

    #[allow(dead_code)]
    pub fn restart(&self) {
        self.run("pg_ctl -w -m fast restart -l /tmp/primary.log");
    }

    pub fn standby(&self) -> PgConnectOptions {
        self.run(r#"
            pg_basebackup -D /tmp/standby -p 5432 -R -X stream --checkpoint=fast
            pg_ctl -D /tmp/standby -o "-k /sockets -p 5433 -c listen_addresses=''" -l /tmp/standby.log -w start
        "#);
        self.primary().port(5433)
    }

    pub fn schema(&self) -> String {
        self.run("pg_dump --schema-only --restrict-key=fedis postgres")
    }

    fn run(&self, script: &str) -> String {
        docker(&["exec", &self.id, "bash", "-euc", script])
    }
}

fn docker(args: &[&str]) -> String {
    let output = Command::new("docker").args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

impl Drop for Cluster {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-f", &self.id]).output();
    }
}
