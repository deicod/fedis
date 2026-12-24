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

// Only binary tests publish loopback ports for the two Fedis logins. All
// administrative commands run inside the newly created container by ID.
pub struct Cluster {
    id: String,
    directory: TempDir,
    tcp: bool,
}

impl Cluster {
    pub fn start(major: u8) -> Self {
        Self::init(major, false)
    }

    #[allow(dead_code)]
    pub fn for_binary() -> Self {
        Self::init(19, true)
    }

    fn init(major: u8, tcp: bool) -> Self {
        let directory = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let sockets = directory.path().join("sockets");
        fs::create_dir(&sockets).unwrap();
        // Container postgres has a different uid. The parent stays private.
        fs::set_permissions(&sockets, fs::Permissions::from_mode(0o777)).unwrap();
        let network = if tcp {
            &["-p", "127.0.0.1::5432", "-p", "127.0.0.1::5433"][..]
        } else {
            &["--network=none"][..]
        };
        let mut args = vec!["run", "--rm", "-d"];
        args.extend_from_slice(network);
        let mount = format!("{}:/sockets", sockets.display());
        let image = format!("postgres:{major}");
        args.extend_from_slice(&[
            "--user=postgres",
            "--tmpfs=/tmp:size=512m,mode=1777",
            "--memory=1g",
            "--cpus=2",
            "-v",
            &mount,
            "-e",
            "PGHOST=/sockets",
            "-e",
            "PGDATA=/tmp/primary",
            &image,
            "sleep",
            "300",
        ]);
        let cluster = Self {
            id: docker(&args).trim().to_owned(),
            tcp,
            directory,
        };
        cluster.run("initdb --no-locale --encoding=UTF8 --auth-local=trust --auth-host=reject");
        if tcp {
            cluster.run(
                r#"echo 'host postgres fedis_runtime,fedis_migrator all scram-sha-256' >> "$PGDATA/pg_hba.conf""#,
            );
        }
        cluster.start_primary();
        cluster
    }

    #[allow(dead_code)]
    pub fn stop_primary(&self) {
        self.run("pg_ctl -w -m fast stop");
    }

    pub fn start_primary(&self) {
        let host = self.listen_address();
        self.run(&format!(
            r#"pg_ctl -o "-k /sockets -c listen_addresses='{host}'" -l /tmp/primary.log -w start"#
        ));
    }

    fn listen_address(&self) -> &'static str {
        if self.tcp { "*" } else { "" }
    }

    #[allow(dead_code)]
    pub fn address(&self, port: u16) -> String {
        docker(&["port", &self.id, &port.to_string()])
            .trim()
            .to_owned()
    }

    pub fn primary(&self) -> PgConnectOptions {
        options(&self.directory.path().join("sockets"))
    }

    #[allow(dead_code)]
    pub fn restart(&self) {
        self.run("pg_ctl -w -m fast restart -l /tmp/primary.log");
    }

    pub fn standby(&self) -> PgConnectOptions {
        self.run(&format!(r#"
            pg_basebackup -D /tmp/standby -p 5432 -R -X stream --checkpoint=fast
            pg_ctl -D /tmp/standby -o "-k /sockets -p 5433 -c listen_addresses='{}'" -l /tmp/standby.log -w start
        "#, self.listen_address()));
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

/// Compare the totals kept with every account with a full count.
#[allow(dead_code)]
pub async fn check_counts(admin: &mut sqlx::PgConnection) {
    let wrong: Vec<String> = sqlx::query_scalar(
        "SELECT a.kind||' '||a.username||' '||coalesce(to_jsonb(c)::text,'has no row')
        FROM fedis.accounts a LEFT JOIN fedis.account_counts c ON c.account_id=a.id
        WHERE CASE WHEN a.kind='local' THEN
            (coalesce(c.followers,0),coalesce(c.following,0),coalesce(c.statuses,0)) <> (
                (SELECT count(*) FROM fedis.local_follows WHERE followed=a.id AND active),
                (SELECT count(*) FROM fedis.local_follows WHERE follower=a.id AND active),
                (SELECT count(*) FROM fedis.posts WHERE author_id=a.id AND deleted_at IS NULL
                    AND audience='public'))
            ELSE c.account_id IS NOT NULL END",
    )
    .fetch_all(admin)
    .await
    .unwrap();
    assert!(wrong.is_empty(), "{wrong:?}");
}

impl Drop for Cluster {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-f", &self.id]).output();
    }
}
