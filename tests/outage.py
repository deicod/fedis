"""M9-16. Run from repository root with Docker and a debug build of Fedis."""

import hashlib
import os
import subprocess as sp
import time
from contextlib import ExitStack
from pathlib import Path
from tempfile import TemporaryDirectory

if not __debug__:
    raise RuntimeError("Run with assertions enabled")


def docker(*args, data=None):
    return sp.check_output(["docker", *args], input=data, text=True, timeout=60).strip()


def wait(check):
    deadline = time.monotonic() + 30
    while not check():
        if time.monotonic() > deadline:
            raise TimeoutError("condition not met")
        time.sleep(0.1)


class Node:
    def __init__(self, stack, shared, name, *, isolated=False):
        self.socket = f"/shared/{name}"
        self.id = docker(
            "run",
            "-d",
            "--memory=1g",
            "--cpus=2",
            "--tmpfs=/var/lib/postgresql:size=512m",
            *(["--network=none"] if isolated else ["-p", "127.0.0.1::5432"]),
            "-v",
            shared + ":/shared",
            "-e",
            "PGDATA=/var/lib/postgresql/db",
            "-e",
            "PGHOST=" + self.socket,
            "--entrypoint",
            "sleep",
            "postgres:19",
            "infinity",
        )
        stack.callback(self.remove)
        docker(
            "exec",
            self.id,
            "install",
            "-d",
            "-o",
            "postgres",
            "-m",
            "700",
            self.socket,
            "/var/lib/postgresql/db",
        )
        self.psql = [
            "docker",
            "exec",
            "-iu",
            "postgres",
            self.id,
            "psql",
            "-XqAt",
            "-v",
            "ON_ERROR_STOP=1",
        ]

    def remove(self):
        if self.id:
            docker("rm", "-fv", self.id)
            self.id = None

    def run(self, script):
        return docker("exec", "-iu", "postgres", self.id, "bash", "-seu", data=script)

    def start(self):
        self.run(f"""pg_ctl -l /tmp/server.log -o '-k {self.socket}' -w start || {{
            cat /tmp/server.log
            exit 1
        }}""")

    def sql(self, statement):
        return sp.check_output(
            self.psql, input=statement, text=True, timeout=15
        ).strip()

    def until(self, condition):
        wait(lambda: self.sql("SELECT " + condition) == "t")

    def replicate(self, source):
        self.run(f'pg_basebackup -h {source.socket} -D "$PGDATA" -R -c fast')
        self.start()
        source.until(
            "EXISTS (SELECT FROM pg_stat_replication WHERE sync_state='sync' AND state='streaming')"
        )
        assert (
            self.sql(
                "SELECT pg_is_in_recovery(),current_setting('transaction_read_only')"
            )
            == "t|on"
        )


def rehearse(stack, media):
    shared = docker("volume", "create")
    stack.callback(docker, "volume", "rm", shared)
    primary = Node(stack, shared, "old")
    docker(
        "exec",
        primary.id,
        "install",
        "-d",
        "-o",
        "postgres",
        "-m",
        "700",
        "/shared/wal",
        "/shared/base",
    )
    primary.run("""initdb --auth-local=peer --auth-host=scram-sha-256 --encoding=UTF8 --no-locale
echo 'host all all all scram-sha-256' >> "$PGDATA/pg_hba.conf"
cat >> "$PGDATA/postgresql.conf" <<'CONF'
listen_addresses = '*'
shared_buffers = '32MB'
archive_mode = on
archive_command = 'cd /shared/wal && (cmp "$PGDATA/%p" %f || (cp "$PGDATA/%p" %f.tmp && sync %f.tmp && ln %f.tmp %f && rm %f.tmp)) && sync .'
CONF""")
    primary.start()
    secrets = {
        role: os.urandom(24).hex() for role in ("fedis_runtime", "fedis_migrator")
    }

    def launch(node, command="worker"):
        role = "fedis_runtime" if command == "worker" else "fedis_migrator"
        address = docker("port", node.id, "5432")
        process = sp.Popen(
            ["target/debug/fedis", command],
            env={
                "FEDIS_DOMAIN": "one.test",
                "DATABASE_URL": f"postgres://{role}:{secrets[role]}@{address}/postgres",
            },
        )
        stack.callback(process.wait)
        stack.callback(process.kill)
        return process

    primary.sql(f"""
        CREATE ROLE fedis_migrator LOGIN PASSWORD '{secrets["fedis_migrator"]}';
        CREATE ROLE fedis_runtime LOGIN PASSWORD '{secrets["fedis_runtime"]}';
        CREATE ROLE fedis_operator NOLOGIN;
        CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;
    """)
    assert launch(primary, "migrate").wait(timeout=30) == 0
    primary.sql("SET ROLE fedis_migrator;" + Path("tests/release/base.sql").read_text())
    primary.run("pg_basebackup -D /shared/base -X none -c fast")
    primary.sql(
        "ALTER SYSTEM SET synchronous_standby_names='*'; SELECT pg_reload_conf()"
    )
    standby = Node(stack, shared, "next")
    standby.replicate(primary)

    # A missing sync peer must block acknowledgement. Restore it without
    # relaxing synchronous_commit, including for the blocked transaction.
    standby.run("pg_ctl -m fast -w stop")
    pending = sp.Popen([*primary.psql, "-c", "CREATE TABLE inventory(digest text)"])
    stack.callback(pending.wait)
    stack.callback(pending.kill)
    primary.until("EXISTS (SELECT FROM pg_stat_activity WHERE wait_event='SyncRep')")
    assert pending.poll() is None
    standby.start()
    assert pending.wait(timeout=15) == 0
    assert primary.sql("SHOW synchronous_commit") == "on"

    primary.sql("SELECT fedis.enqueue('worker_test',9)")
    old = launch(primary)
    primary.until("NOT EXISTS (SELECT FROM fedis.jobs)")

    # Keep an external record of acknowledged changes and the old lease.
    with media.open("xb") as file:
        file.write(os.urandom(4096))
        file.flush()
        os.fsync(file.fileno())

    digest = hashlib.sha256(media.read_bytes()).hexdigest()
    lease = primary.sql(f"""BEGIN;
        INSERT INTO inventory VALUES ('{digest}');
        UPDATE fedis.users SET state='disabled';
        DO $$ BEGIN FOR i IN 1..8 LOOP PERFORM fedis.enqueue('worker_test',i); END LOOP; END $$;
        SET LOCAL ROLE fedis_runtime;
        SELECT job_id,generation FROM fedis.claim_jobs('worker_test',8) ORDER BY 1;
        COMMIT;""")
    assert len(lease.splitlines()) == 8
    job, token = map(int, lease.splitlines()[0].split("|"))
    assert old.poll() is None
    point = primary.sql("SELECT pg_current_wal_flush_lsn()")
    primary.until(
        f"EXISTS (SELECT FROM pg_stat_replication WHERE sync_state='sync' AND flush_lsn >= '{point}')"
    )
    down = time.monotonic()
    old.kill()
    old.wait(timeout=5)
    primary.remove()
    standby.until(f"pg_is_in_recovery() AND pg_last_wal_replay_lsn() >= '{point}'")
    assert standby.sql("SELECT pg_promote()") == "t"
    assert (
        standby.sql(
            "SELECT pg_is_in_recovery(),current_setting('transaction_read_only')"
        )
        == "f|off"
    )
    replacement = Node(stack, shared, "replacement")
    replacement.replicate(standby)
    assert standby.sql("SELECT state FROM fedis.users") == "disabled"
    assert (
        standby.sql("SELECT digest FROM inventory")
        == hashlib.sha256(media.read_bytes()).hexdigest()
        == digest
    )
    assert (
        standby.sql(
            "SET ROLE fedis_runtime; SELECT account_id FROM fedis.active_memberships(1)"
        )
        == ""
    )
    assert standby.sql(
        "SELECT work_id FROM fedis.jobs WHERE kind='worker_test' ORDER BY 1"
    ).splitlines() == list(map(str, range(1, 9)))
    assert (
        standby.sql(f"""SELECT fedis.lock_job({job},{token});
        UPDATE fedis.jobs SET lease_until=clock_timestamp() WHERE lease_until IS NOT NULL;
        SET ROLE fedis_runtime;
        SELECT fedis.finish_job({job},{token},NULL)""")
        == "t\nf"
    )
    first = standby.sql("SELECT pg_walfile_name(pg_current_wal_insert_lsn())")
    assert first.startswith("00000002")
    standby.sql("SELECT pg_switch_wal()")
    standby.until(f"'{first}' IN (SELECT pg_ls_dir('/shared/wal'))")
    worker = launch(standby)
    # A committed completion proves the new pool can do useful work.
    standby.until("(SELECT count(*) FROM fedis.jobs) < 8")
    opened = time.monotonic()
    standby.until("NOT EXISTS (SELECT FROM fedis.jobs)")
    drained = time.monotonic()
    worker.terminate()
    assert worker.wait(timeout=10) == 0

    # Replay exclusively from the pre-failure base and shared archive.
    end = standby.sql("SELECT pg_create_restore_point('drained')")
    last = standby.sql(f"SELECT pg_walfile_name('{end}')")
    standby.sql("SELECT pg_switch_wal()")
    standby.until(f"'{last}' IN (SELECT pg_ls_dir('/shared/wal'))")
    audit = Node(stack, shared, "audit")
    audit.run("""cd "$PGDATA"
cp -a /shared/base/. .
touch recovery.signal
cat >>postgresql.conf <<'CONF'
restore_command = 'cp /shared/wal/%f %p'
recovery_target_name = 'drained'
recovery_target_action = 'pause'
CONF""")
    audit.start()
    audit.until("pg_is_in_recovery() AND pg_get_wal_replay_pause_state()='paused'")
    assert audit.sql("SELECT digest FROM inventory") == digest
    assert audit.sql("SELECT state FROM fedis.users") == "disabled"
    assert audit.sql("SELECT count(*) FROM fedis.jobs") == "0"
    print(
        f"acknowledged through {point}, loss 0, reopened {opened - down:.2f}s, 8 jobs drained in {drained - opened:.2f}s, archive through {end} ({last})"
    )
    assert opened - down <= 900


if __name__ == "__main__":
    with ExitStack() as stack:
        rehearse(stack, Path(stack.enter_context(TemporaryDirectory())) / "media")
