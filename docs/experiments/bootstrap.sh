#!/usr/bin/env bash
# Exercise the proposed startup checks in disposable databases, without Fedis.
set -euo pipefail

for major in 18 19; do
    docker run --rm -i --network none --user postgres --cpus 2 --memory 1g -e MAJOR="$major" \
        --tmpfs /tmp:size=512m,mode=1777 "postgres:$major" bash -seu <<'CONTAINER'
set -o pipefail
export PGDATA=/tmp/data PGHOST=/tmp
initdb --no-locale --encoding=UTF8 --auth-local=trust --auth-host=reject >/dev/null
pg_ctl -o "-k /tmp -c listen_addresses=''" -l /tmp/server.log -w start >/dev/null
stop_nodes() {
    if test -f /tmp/standby/postmaster.pid; then
        pg_ctl -D /tmp/standby -w -m fast stop >/dev/null
    fi
    pg_ctl -w -m fast stop >/dev/null
}
trap stop_nodes EXIT
query() {
    psql -XqAt -v ON_ERROR_STOP=1 "$@"
}
preflight() {
    query -c "SELECT current_setting('server_version_num')::int >= 190000
                 AND NOT pg_is_in_recovery()
                 AND NOT current_setting('transaction_read_only')::boolean"
}
version=$(query -c 'SHOW server_version_num')
test "$((version / 10000))" = "$MAJOR"
if [[ $MAJOR == 18 ]]; then
    test "$(preflight)" = f
    echo "PostgreSQL $version rejected before schema creation"
    exit 0
fi
test "$(preflight)" = t
test "$(PGOPTIONS='-c default_transaction_read_only=on' preflight)" = f
echo "PostgreSQL $version accepted, read-only session rejected"

query <<'SQL'
CREATE ROLE migrator;
CREATE ROLE api;
CREATE SCHEMA fedis AUTHORIZATION migrator;
SET ROLE migrator;
CREATE TABLE fedis.instance (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    domain text NOT NULL
);
GRANT USAGE ON SCHEMA fedis TO api;
GRANT SELECT ON fedis.instance TO api;
BEGIN;
INSERT INTO fedis.instance (domain) VALUES ('interrupted.test');
ROLLBACK;
SQL
test "$(query -c 'SELECT count(*) FROM fedis.instance')" = 0

# The separate SELECT sees a concurrent winner under READ COMMITTED.
register_domain() {
    query -v domain="$1" <<'SQL'
SET ROLE migrator;
BEGIN ISOLATION LEVEL READ COMMITTED;
INSERT INTO fedis.instance (domain) VALUES (:'domain') ON CONFLICT (singleton) DO NOTHING;
SELECT domain = :'domain' AS matches FROM fedis.instance WHERE singleton \gset
\if :matches
    COMMIT;
    \echo accepted
\else
    ROLLBACK;
    \echo rejected
\endif
SQL
}
pids=()
for i in {1..4}; do
    for domain in alpha.test beta.test; do
        register_domain "$domain" >"/tmp/$domain-$i" &
        pids+=("$!")
    done
done
for pid in "${pids[@]}"; do wait "$pid"; done

read_domain() {
    query -c 'SET ROLE api; SELECT domain FROM fedis.instance'
}
stored=$(read_domain)
[[ $stored == alpha.test || $stored == beta.test ]]
for domain in alpha.test beta.test; do
    expected=rejected
    if [[ $stored == "$domain" ]]; then expected=accepted; fi
    for i in {1..4}; do test "$(cat "/tmp/$domain-$i")" = "$expected"; done
done
echo 'Eight initializers, four accepted for the same domain, four conflicts'

if query -c "SET ROLE api; UPDATE fedis.instance SET domain='changed.test'" 2>/tmp/error; then
    echo 'Runtime role unexpectedly changed the instance domain'
    exit 1
fi
grep -q 'permission denied for table instance' /tmp/error
pg_ctl -w -m fast restart -l /tmp/server.log >/dev/null
test "$(read_domain)" = "$stored"
test "$(register_domain "$stored")" = accepted
echo 'Runtime update denied, domain preserved across restart and repeated setup'

# A readable replica with the right identity still cannot serve as primary.
pg_basebackup -D /tmp/standby -p 5432 -R -X stream --checkpoint=fast
pg_ctl -D /tmp/standby -o "-k /tmp -p 5433 -c listen_addresses=''" \
    -l /tmp/standby.log -w start >/dev/null
test "$(query -p 5433 -c 'SELECT pg_is_in_recovery()')" = t
test "$(PGPORT=5433 read_domain)" = "$stored"
test "$(PGPORT=5433 preflight)" = f
echo 'Readable standby with matching identity rejected'
CONTAINER
done
