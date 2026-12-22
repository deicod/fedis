"""Rehearse a rolling worker upgrade in a private copy and disposable PostgreSQL 19."""

import os
import shutil
import subprocess as sp
import time
from pathlib import Path
from tempfile import TemporaryDirectory

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]

if not __debug__:
    raise RuntimeError("Run with assertions enabled")


def insert(path, marker, addition):
    source = path.read_text()
    if source.count(marker) != 1:
        raise ValueError(f"update release fixture for {path.name}")
    path.write_text(source.replace(marker, addition + marker))


def build(directory):
    for name in ("Cargo.toml", "Cargo.lock"):
        shutil.copy(ROOT / name, directory)
    for name in ("src", "migrations"):
        shutil.copytree(ROOT / name, directory / name)
    jobs = directory / "src/jobs.rs"
    migration = directory / "src/database/migration.rs"
    for version in (0, 1, 2):
        if version:
            kind = f"release_v{version}"
            insert(jobs, '        "worker_test",', f'        "{kind}",\n')
            insert(
                jobs,
                '        "expand" =>',
                f'        "{kind}" => "SELECT fedis.increment_v{version}($1,$2)",\n',
            )
        if version == 1:
            shutil.copy(HERE / "expand.sql", directory / "migrations/expand.sql")
            insert(
                migration,
                "    ]\n}",
                """        Migration::new(
            999999, "release fixture".into(), MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/expand.sql")), false,
        ),
""",
            )
        sp.run(
            ["cargo", "build", "--locked", "--target-dir", "target"],
            cwd=directory,
            check=True,
        )
        shutil.copy(directory / "target/debug/fedis", directory / f"worker{version}")


BATCH = """
WITH page AS (
    SELECT id FROM fedis.counters
    WHERE id > (SELECT last_id FROM fedis.progress)
    ORDER BY id LIMIT 3 FOR UPDATE
), copied AS (
    UPDATE fedis.counters SET mirror = total WHERE id IN (SELECT id FROM page)
    RETURNING id
)
UPDATE fedis.progress SET last_id = (SELECT max(id) FROM copied)
WHERE EXISTS (SELECT FROM copied) RETURNING last_id;
"""


def rehearse(directory, container, children):
    psql = [
        "docker",
        "exec",
        "-i",
        container,
        "psql",
        "-XqAt",
        "-v",
        "ON_ERROR_STOP=1",
        "-U",
        "postgres",
        "-d",
        "postgres",
    ]

    def sql(statement):
        return sp.check_output(psql, input=statement, text=True, timeout=10).strip()

    def wait(statement):
        deadline = time.monotonic() + 6
        while sql(statement) != "t":
            if time.monotonic() > deadline:
                raise TimeoutError(statement)
            time.sleep(0.05)

    def start(args, **kwargs):
        process = sp.Popen(args, **kwargs)
        children.append(process)
        return process

    address = sp.check_output(["docker", "port", container, "5432"], text=True).strip()

    passwords = {
        role: os.urandom(24).hex() for role in ("fedis_runtime", "fedis_migrator")
    }

    def binary(version, command="worker"):
        role = "fedis_runtime" if command == "worker" else "fedis_migrator"
        return start(
            [directory / f"worker{version}", command],
            stderr=sp.PIPE,
            text=True,
            env={
                "FEDIS_DOMAIN": "one.test",
                "DATABASE_URL": f"postgres://{role}:{passwords[role]}@{address}/postgres",
            },
        )

    def exited(process, error=""):
        _, stderr = process.communicate(timeout=10)
        assert process.returncode == int(bool(error)) and stderr.strip() == error, (
            stderr
        )

    def protected(active=False):
        assert sql(
            "SET ROLE fedis_runtime; SELECT account_id FROM fedis.active_memberships(1)"
        ) == ("70000" if active else "")
        assert (
            sql("""SET ROLE fedis_runtime;
            SELECT NOT has_table_privilege('fedis.counters','UPDATE')
               AND NOT has_table_privilege('fedis.jobs','DELETE')
               AND NOT has_column_privilege('fedis.oauth_applications','confidential','INSERT')
               AND NOT has_function_privilege('fedis.enqueue(text,bigint)','EXECUTE')""")
            == "t"
        )

    deadline = time.monotonic() + 30
    while sp.run(
        [
            "docker",
            "exec",
            container,
            "pg_isready",
            "-h",
            "127.0.0.1",
            "-U",
            "postgres",
        ],
        check=False,
        stdout=sp.DEVNULL,
    ).returncode:
        if time.monotonic() > deadline:
            raise TimeoutError("database startup")
        time.sleep(0.2)
    sql(f"""CREATE ROLE fedis_migrator LOGIN PASSWORD '{passwords["fedis_migrator"]}';
           CREATE ROLE fedis_runtime LOGIN PASSWORD '{passwords["fedis_runtime"]}';
           CREATE ROLE fedis_operator NOLOGIN;
           CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;""")
    exited(binary(0, "migrate"))
    sql("SET ROLE fedis_migrator;" + (HERE / "base.sql").read_text())
    protected(active=True)
    incompatible = "incompatible PostgreSQL migration history"
    exited(binary(2), incompatible)
    exited(binary(1, "migrate"))
    exited(binary(0), incompatible)
    protected(active=True)

    # Lock the first page until each process reaches its own handler.
    batch = start(psql, stdin=sp.PIPE, stdout=sp.PIPE, text=True)
    batch.stdin.write("SET ROLE fedis_migrator; BEGIN;\n" + BATCH + "\n")
    batch.stdin.flush()
    wait(
        "SELECT EXISTS (SELECT FROM pg_stat_activity WHERE state='idle in transaction' AND query LIKE '%fedis.progress%')"
    )
    sql("SELECT fedis.enqueue('release_v1',1)")
    old = binary(1)
    blocked = """SELECT EXISTS (SELECT FROM pg_stat_activity WHERE usename='fedis_runtime'
                 AND wait_event_type='Lock' AND query LIKE '%increment_v{}(%')"""
    wait(blocked.format(1))
    new = binary(2)
    sql(
        "UPDATE fedis.inputs SET delta=7 WHERE id IN (2,5); SELECT fedis.enqueue('release_v2',2)"
    )
    wait(blocked.format(2))
    sql("UPDATE fedis.users SET state='disabled'")
    protected()
    old.terminate()
    output, _ = batch.communicate("COMMIT;\n", timeout=5)
    assert batch.returncode == 0 and output.strip() == "3"
    exited(old)
    empty = "SELECT NOT EXISTS (SELECT FROM fedis.jobs)"
    wait(empty)
    assert sql("SELECT total,mirror FROM fedis.counters WHERE id=1") == "9|9"

    # Resume in fresh sessions. New workers still understand old payloads.
    sql("SELECT fedis.enqueue('release_v1',3)")
    for expected in ("6", "9", "12", ""):
        assert sql("SET ROLE fedis_migrator;" + BATCH) == expected
    wait(empty)
    new.terminate()
    exited(new)

    # Roll back with a V2 job pending. Old code must skip it without claiming.
    sql("SELECT fedis.enqueue('release_v2',5); SELECT fedis.enqueue('release_v1',4)")
    rollback = binary(1)
    wait("SELECT NOT EXISTS (SELECT FROM fedis.jobs WHERE kind='release_v1')")
    rollback.terminate()
    exited(rollback)
    assert sql("SELECT kind,generation FROM fedis.jobs") == "release_v2|0"
    assert sql("SELECT total,mirror FROM fedis.counters WHERE id=1") == "11|11"
    protected()
    resumed = binary(2)
    wait(empty)
    resumed.terminate()
    exited(resumed)
    assert sql("SELECT count(*),count(DISTINCT job_id) FROM fedis.receipts") == "5|5"
    assert (
        sql("""SELECT count(*) FROM fedis.counters WHERE mirror=total
                AND total=CASE WHEN id=1 THEN 18 ELSE id END""")
        == "12"
    )


def run(directory):
    container = sp.check_output(
        [
            "docker",
            "run",
            "--rm",
            "-d",
            "--memory=1g",
            "--cpus=2",
            "-p",
            "127.0.0.1::5432",
            "--tmpfs=/var/lib/postgresql:size=512m",
            "-e",
            "POSTGRES_PASSWORD=" + os.urandom(24).hex(),
            "postgres:19",
        ],
        text=True,
    ).strip()
    children = []
    try:
        rehearse(directory, container, children)
    finally:
        for child in children:
            if child.poll() is None:
                child.kill()
                child.wait()
        sp.run(["docker", "rm", "-f", container], check=True)
    print("Release rehearsal passed")


if __name__ == "__main__":
    with TemporaryDirectory() as tmp:
        build(Path(tmp))
        run(Path(tmp))
