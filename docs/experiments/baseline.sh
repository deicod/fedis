#!/usr/bin/env bash
# Run from the repository root on Linux with local Docker and cgroup v2.
set -euo pipefail
unset PGHOSTADDR
export FEDIS_DOMAIN=one.test
cargo build --release --locked
binary=${CARGO_TARGET_DIR:-target}/release/fedis
db=$(docker run --rm -d --user=postgres --tmpfs=/tmp:mode=1777,size=512m \
    -e PGDATA=/tmp/primary -e PGHOST=/tmp -p 127.0.0.1::5432 postgres:19 sleep 180)
pid=
cleanup() {
    if [[ -n $pid ]]; then kill -TERM "$pid" 2>/dev/null || true; fi
    docker rm -f "$db" >/dev/null
}
trap cleanup EXIT
docker exec "$db" bash -ec '
    postgres -V
    initdb --no-locale --encoding=UTF8 --auth-local=trust --auth-host=reject >/dev/null
    echo "host postgres fedis_migrator,fedis_runtime all scram-sha-256" >> "$PGDATA/pg_hba.conf"
    pg_ctl -o "-k /tmp -h 0.0.0.0" -l /tmp/server.log -w start
'
address=$(docker port "$db" 5432)
migration_password=$(openssl rand -hex 24)
runtime_password=$(openssl rand -hex 24)
docker exec -i "$db" psql -X -v ON_ERROR_STOP=1 postgres <<SQL
CREATE ROLE fedis_migrator LOGIN PASSWORD '$migration_password';
CREATE ROLE fedis_runtime LOGIN PASSWORD '$runtime_password';
CREATE ROLE fedis_operator NOLOGIN;
CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;
SQL
DATABASE_URL="postgres://fedis_migrator:$migration_password@$address/postgres" \
    "$binary" migrate
DATABASE_URL="postgres://fedis_runtime:$runtime_password@$address/postgres" \
    "$binary" serve &
pid=$!
python3 docs/experiments/baseline.py "$pid" "$(docker inspect -f '{{.State.Pid}}' "$db")"
kill -TERM "$pid"
wait "$pid"
pid=
