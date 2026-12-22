"""M9-17. From the repository root, run cargo build --locked then python3 -B tests/rollback.py."""

import os
import subprocess as sp
from contextlib import ExitStack
from pathlib import Path

from outage import Node, docker


def script(name):
    return Path(f"tests/rollback/{name}.sql").read_text()


def export(source, name):
    through = source.sql("SELECT pg_current_wal_flush_lsn()")
    source.sql(script("export"))
    manifest = source.run(f"""cd /shared/history
mkdir {name}
mv actors members posts sends {name}
cd {name}
sha256sum actors members posts sends""")
    return through, manifest


def capture(stack, shared):
    source = Node(stack, shared, "source")
    docker(
        "exec",
        source.id,
        "install",
        "-d",
        "-o",
        "postgres",
        "-m",
        "700",
        "/shared/wal",
        "/shared/base",
        "/shared/history",
    )
    source.run("""initdb --auth-local=peer --auth-host=scram-sha-256 --encoding=UTF8 --no-locale
echo 'host all all all scram-sha-256' >> "$PGDATA/pg_hba.conf"
cat >> "$PGDATA/postgresql.conf" <<'CONF'
listen_addresses = '*'
shared_buffers = '32MB'
archive_mode = on
archive_command = 'cp %p /shared/wal/%f.tmp && mv /shared/wal/%f.tmp /shared/wal/%f'
plpgsql.check_asserts = on
CONF""")
    source.start()
    password = os.urandom(24).hex()
    source.sql(f"""
        CREATE ROLE fedis_migrator LOGIN PASSWORD '{password}';
        CREATE ROLE fedis_runtime NOLOGIN;
        CREATE ROLE fedis_operator NOLOGIN;
        CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;
    """)
    address = docker("port", source.id, "5432")
    sp.run(
        ["target/debug/fedis", "migrate"],
        check=True,
        timeout=30,
        env={
            "FEDIS_DOMAIN": "one.test",
            "DATABASE_URL": f"postgres://fedis_migrator:{password}@{address}/postgres",
        },
    )
    source.sql("ALTER ROLE fedis_migrator NOLOGIN PASSWORD NULL")
    source.run(
        "pg_basebackup -D /shared/base -X stream -c fast && pg_verifybackup /shared/base"
    )
    source.sql(script("before") + script("expand"))
    lease = source.sql(
        "SET ROLE fedis_runtime; SELECT * FROM fedis.claim_deliveries(1)"
    )
    # Keep the lease valid across all three restores. Cancellation must
    # stand on its own even on a slow host.
    source.sql(
        "UPDATE fedis.jobs SET lease_until=now()+interval '10 minutes' WHERE kind='deliver'"
    )
    target = source.sql("SELECT pg_create_restore_point('before_error')")
    source.sql(script("later") + script("expand"))
    # A perfectly intact export can still be missing later restrictions.
    prefix = export(source, "prefix")
    source.sql("""
        SET ROLE fedis_runtime;
        SELECT fedis.change_membership(sha256('owner'),70000,2,'remove');
    """)
    assert (
        source.sql("SET ROLE fedis_runtime; SELECT * FROM fedis.active_memberships(2)")
        == ""
    )
    # Record the last acknowledgement separately from the file inventory.
    fence = source.sql("SELECT pg_current_wal_flush_lsn()")
    complete = export(source, "full")
    assert prefix[0] != fence
    last = source.sql(f"SELECT pg_walfile_name('{fence}')")
    source.sql("SELECT pg_switch_wal()")
    source.until(f"'{last}' IN (SELECT pg_ls_dir('/shared/wal'))")
    source.run("pg_ctl -m fast -w stop")
    source.remove()
    print(f"Fenced source through {fence}, restore target {target}")
    return target, fence, prefix, complete, tuple(map(int, lease.split("|")))


def restore(stack, shared, name, target, lease):
    node = Node(stack, shared, name, isolated=True)
    node.run("""cd "$PGDATA"
cp -a /shared/base/. .
touch recovery.signal
cat >>postgresql.conf <<'CONF'
listen_addresses = ''
archive_mode = off
restore_command = 'cp /shared/wal/%f %p'
recovery_target_timeline = 'current'
recovery_target_name = 'before_error'
recovery_target_action = 'pause'
CONF
echo 'local postgres fedis_runtime peer map=probe' >pg_hba.conf
echo 'local all postgres peer' >>pg_hba.conf
echo 'local replication postgres peer' >>pg_hba.conf
echo 'probe postgres fedis_runtime' >>pg_ident.conf
""")
    node.start()
    node.until("pg_is_in_recovery() AND pg_get_wal_replay_pause_state()='paused'")
    assert node.sql("SELECT pg_last_wal_replay_lsn()") == target
    assert node.sql("SELECT domain FROM fedis.instance") == "one.test"
    assert node.sql("SELECT username FROM fedis.accounts WHERE id=70000") == "a"
    job, token, item = lease
    assert (
        node.sql(f"""
        SET ROLE fedis_runtime;
        SELECT account_id FROM fedis.verify_token(sha256('revoked'));
        SELECT role FROM fedis.active_memberships(2);
        SELECT fedis.read_note('https://one.test/users/a/statuses/655361',NULL) IS NOT NULL;
        SELECT payload::jsonb->>'type' FROM fedis.delivery_target({job},{token},{item});
    """)
        == "70000\nmanager\nt\nCreate"
    )
    return node


def runtime(node, sql):
    return sp.check_output(
        [*node.psql, "-U", "fedis_runtime", "-d", "postgres"],
        input=sql,
        text=True,
        timeout=15,
    ).strip()


def reopen(node, evidence, fence, lease):
    through, manifest = evidence
    if node.run("cd /tmp/history; sha256sum actors members posts sends") != manifest:
        return False
    if not fence or node.sql(f"SELECT '{through}'::pg_lsn >= '{fence}'::pg_lsn") != "t":
        return False
    node.sql("SELECT pg_wal_replay_resume()")
    node.until("NOT pg_is_in_recovery()")
    node.sql(script("reconcile") + script("expand") + script("check"))
    node.run("pg_basebackup -D /tmp/new -X stream -c fast && pg_verifybackup /tmp/new")
    # Staged local probes only. Neither server nor workers are started.
    node.sql("ALTER ROLE fedis_runtime LOGIN")
    job, token, item = lease
    client = runtime(
        node,
        f"""
        SELECT count(*) FROM fedis.verify_token(sha256('revoked'));
        SELECT count(*) FROM fedis.verify_token(sha256('app'));
        SELECT count(*) FROM fedis.use_session(sha256('session'));
        SELECT count(*) FROM fedis.active_memberships(2);
        SELECT fedis.read_note('https://one.test/users/a/statuses/655361',NULL) IS NULL;
        SELECT count(*) FROM fedis.delivery_target({job},{token},{item});
        SELECT fedis.finish_delivery({job},{token},'sent');
    """,
    )
    assert client.splitlines() == ["0", "0", "0", "0", "t", "0", "f"]
    worker = runtime(
        node,
        """
        BEGIN;
        SELECT * FROM fedis.claim_deliveries(1) \\gset
        SELECT activity, inbox, payload::jsonb->>'type'
        FROM fedis.delivery_target(:job,:token,:delivery);
        ROLLBACK;
    """,
    )
    assert (
        worker
        == "https://one.test/users/a/statuses/655361/delete|https://peer.test/inbox|Delete"
    )
    return True


def rehearse(stack):
    shared = docker("volume", "create")
    stack.callback(docker, "volume", "rm", shared)
    target, fence, prefix, complete, lease = capture(stack, shared)
    for name in ("gap", "damaged", "complete"):
        node = restore(stack, shared, name, target, lease)
        folder = "prefix" if name == "gap" else "full"
        node.run(f"cp -a /shared/history/{folder} /tmp/history")
        if name == "damaged":
            node.run("sed -i '$d' /tmp/history/posts")
        evidence = prefix if name == "gap" else complete
        opened = reopen(node, evidence, fence, lease)
        assert opened == (name == "complete")
        assert node.sql(
            "SELECT pg_is_in_recovery(),rolcanlogin FROM pg_roles WHERE rolname='fedis_runtime'"
        ) == ("f|t" if opened else "t|f")
        assert docker("inspect", "-f", "{{.HostConfig.NetworkMode}}", node.id) == "none"
        assert node.sql("SHOW listen_addresses") == ""
        assert (
            node.sql(
                "SELECT sum(attempts),count(*) FILTER(WHERE outcome='sent') FROM fedis.deliveries"
            )
            == "1|0"
        )
        print(
            name,
            "client and Delete probes passed" if opened else "isolated, replay paused",
            "no outbound send",
            sep=", ",
        )
        node.remove()


if __name__ == "__main__":
    with ExitStack() as stack:
        rehearse(stack)
