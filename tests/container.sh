#!/usr/bin/env bash
# Exercise the release image on a private bridge with disposable PostgreSQL 19.
set -euo pipefail
image=${1:?usage: tests/container.sh IMAGE [VERSION]}
version=$(docker run --rm --network none "$image" --version)
echo "$version"
if [[ $# -ge 2 && $version != "fedis $2" ]]; then
    echo "Expected fedis $2, got $version" >&2
    exit 1
fi
test "$(docker run --rm --network none --entrypoint id "$image" -u)" = 65532

network="fedis-test-$(openssl rand -hex 8)"
db=
server=
cleanup() {
    if [[ -n $server ]]; then docker rm -fv "$server" >/dev/null; fi
    if [[ -n $db ]]; then docker rm -fv "$db" >/dev/null; fi
    docker network rm "$network" >/dev/null
}
docker network create "$network" >/dev/null
trap cleanup EXIT
db=$(docker run -d --network "$network" --network-alias db --user postgres \
    --tmpfs /tmp:mode=1777,size=512m -e PGDATA=/tmp/primary -e PGHOST=/tmp \
    postgres:19 sleep 300)
docker exec "$db" bash -ec '
    initdb --no-locale --encoding=UTF8 --auth-local=trust --auth-host=reject >/dev/null
    echo "host postgres fedis_migrator,fedis_runtime all scram-sha-256" >> "$PGDATA/pg_hba.conf"
    pg_ctl -o "-k /tmp -h 0.0.0.0" -l /tmp/server.log -w start
'
migration_password=$(openssl rand -hex 24)
runtime_password=$(openssl rand -hex 24)
docker exec -i "$db" psql -X -v ON_ERROR_STOP=1 postgres <<SQL
CREATE ROLE fedis_migrator LOGIN PASSWORD '$migration_password';
CREATE ROLE fedis_runtime LOGIN PASSWORD '$runtime_password';
CREATE ROLE fedis_operator NOLOGIN;
CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;
SQL

export FEDIS_DOMAIN=one.test
export DATABASE_URL="postgres://fedis_migrator:$migration_password@db/postgres"
docker run --rm --network "$network" -e FEDIS_DOMAIN -e DATABASE_URL "$image" migrate
export DATABASE_URL="postgres://fedis_runtime:$runtime_password@db/postgres"
# The web client is there unless the instance turns it off.
for client in FEDIS_WEB_CLIENT=0 ""; do
    server=$(docker run -d --network "$network" -e FEDIS_DOMAIN -e DATABASE_URL \
        ${client:+-e "$client"} -p 127.0.0.1::8080 "$image")
    address=$(docker port "$server" 8080/tcp)
    for path in health ready; do
        curl --noproxy '*' -fsS --retry 8 --retry-all-errors --retry-delay 1 \
            --max-time 2 "http://$address/$path" >/dev/null
    done
    if [[ -n $client ]]; then
        for path in / /home /@alex; do
            status=$(curl --noproxy '*' -sS --max-time 2 -o /dev/null -w '%{http_code}' \
                "http://$address$path")
            test "$status" = 404
        done
    else
        # The page and its hashed script must come from the embedded client.
        page=$(curl --noproxy '*' -fsS --max-time 2 "http://$address/")
        script=$(grep -om1 '/assets/[^"]*\.js' <<< "$page")
        curl --noproxy '*' -fsS --max-time 2 "http://$address$script" >/dev/null
    fi
    docker stop "$server" >/dev/null
    test "$(docker wait "$server")" = 0
    docker rm -v "$server" >/dev/null
    server=
done
