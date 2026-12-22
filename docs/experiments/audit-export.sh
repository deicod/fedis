#!/usr/bin/env bash
# Synthetic M9-12 drill. No connection to an existing database or archive.
set -euo pipefail
umask 077
work=$(mktemp -d)
cleanup() {
    for node in "${source_id:-}" "${archive_id:-}"; do
        if [[ -n $node ]]; then docker rm -f "$node" >/dev/null; fi
    done
    rm -rf "$work"
}
trap cleanup EXIT
cluster() {
    docker run --rm -d --network none --user postgres --cpus 1 --memory 512m \
        --tmpfs /tmp:size=256m,mode=1777 -e PGDATA=/tmp/data -e PGHOST=/tmp \
        postgres:19 sleep 300
}
source_id=$(cluster)
archive_id=$(cluster)
for node in "$source_id" "$archive_id"; do
    docker exec "$node" bash -ec '
        initdb --no-locale --encoding=UTF8 --auth-local=trust --auth-host=reject >/dev/null
        pg_ctl -o "-k /tmp -c listen_addresses= -c shared_buffers=16MB" -l /tmp/server.log -w start'
done
query() {
    local node=$1
    shift
    docker exec -i "$node" psql -XqAt -v ON_ERROR_STOP=1 -d postgres "$@"
}
primary() { query "$source_id" "$@"; }
vault() { query "$archive_id" "$@"; }

primary <<'SQL'
CREATE ROLE fedis_migrator;
CREATE ROLE fedis_runtime;
CREATE ROLE fedis_operator;
CREATE ROLE audit_reader LOGIN;
CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;
SQL
# Use the actual M9-02 table definition without unrelated staff routines.
sed '/^-- Only copy structured grant data/,$d' "$(dirname "$0")"/../../migrations/0091_audit.sql | primary
primary <<'SQL'
GRANT USAGE ON SCHEMA fedis TO audit_reader;
GRANT SELECT ON fedis.audit_events TO audit_reader;
ALTER ROLE audit_reader SET log_statement = 'all';
SQL
vault <<'SQL'
CREATE ROLE collector LOGIN;
CREATE TABLE history(id bigint PRIMARY KEY, payload text NOT NULL);
CREATE TABLE coverage(verified timestamptz DEFAULT clock_timestamp(), events bigint, last_id bigint);
GRANT INSERT, SELECT ON history, coverage TO collector;
SQL

# Two passes in one snapshot. Compare the exact set, including late commits
# below the previous maximum. A footer distinguishes EOF from truncation.
capture() {
    primary -U audit_reader >"$work/batch" <<'SQL'
BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;
SET LOCAL TIME ZONE 'UTC';
COPY (SELECT 'manifest', id, encode(sha256(convert_to(row_to_json(e)::text,'UTF8')),'hex')
      FROM fedis.audit_events e ORDER BY id) TO STDOUT;
COPY (SELECT 'event', id, row_to_json(e)::text FROM fedis.audit_events e ORDER BY id) TO STDOUT;
COPY (SELECT 'end', count(*), '-' FROM fedis.audit_events) TO STDOUT;
COMMIT;
SQL
}

# One collector per history. No receipt or new rows survive a failed check.
publish() {
    vault -U collector -1 -c 'CREATE TEMP TABLE batch(kind text, id bigint, body text NOT NULL,
        PRIMARY KEY(kind,id))' -c 'COPY batch FROM STDIN' -c "
    DO \$\$
    DECLARE
        first_gap bigint;
        last_gap bigint;
    BEGIN
        IF (SELECT count(*) FROM batch WHERE kind='end') <> 1 OR
           (SELECT id FROM batch WHERE kind='end') <>
           (SELECT count(*) FROM batch WHERE kind='manifest') THEN
            RAISE EXCEPTION 'incomplete audit manifest';
        END IF;
        SELECT min(id),max(id) INTO first_gap,last_gap FROM
            (SELECT id,body FROM batch WHERE kind='manifest') m
            FULL JOIN (SELECT id,body FROM batch WHERE kind='event') e USING(id)
            WHERE m.body IS DISTINCT FROM encode(sha256(convert_to(e.body,'UTF8')),'hex');
        IF first_gap IS NOT NULL THEN
            RAISE EXCEPTION 'audit transfer mismatch within %..%',first_gap,last_gap;
        END IF;

        INSERT INTO history SELECT id,body FROM batch WHERE kind='event'
            ON CONFLICT DO NOTHING;
        SELECT min(id),max(id) INTO first_gap,last_gap FROM history h
            FULL JOIN (SELECT id,body FROM batch WHERE kind='event') e USING(id)
            WHERE h.payload IS DISTINCT FROM e.body;
        IF first_gap IS NOT NULL THEN
            RAISE EXCEPTION 'audit history diverged within %..%',first_gap,last_gap;
        END IF;
        INSERT INTO coverage(events,last_id) SELECT count(*),max(id) FROM history;
    END
    \$\$;" <"$1"
}

append() {
    primary -c "INSERT INTO fedis.audit_events(actor_login,target_user_id,action,reason_code)
        SELECT session_user,n,'remove_staff','operator' FROM generate_series(1,$1) n"
}
expect_alert() {
    if publish "$1" 2>"$work/error"; then echo 'missing alert' >&2; exit 1; fi
    grep -F "$2" "$work/error"
}
append 2
capture
publish "$work/batch"
docker exec "$source_id" pg_dump -Fc -f /tmp/older postgres
primary -c "BEGIN; INSERT INTO fedis.audit_events(actor_login,target_user_id,action,reason_code)
    VALUES(session_user,1,'remove_staff','operator'); ROLLBACK"
append 4
capture
sed '$d' "$work/batch" >"$work/partial"
expect_alert "$work/partial" 'incomplete audit manifest'
awk '!($1=="event" && ($2==4 || $2==5))' "$work/batch" >"$work/gap"
expect_alert "$work/gap" 'audit transfer mismatch within 4..5'
[[ $(vault -c 'SELECT count(*) FROM coverage') == 1 ]]
[[ $(vault -c 'SELECT count(*) FROM history') == 2 ]]
publish "$work/batch"
publish "$work/batch"
[[ $(vault -c 'SELECT count(*) FROM coverage WHERE events=6 AND last_id=7') == 2 ]]
for command in 'DELETE FROM history' 'UPDATE history SET payload=NULL' 'TRUNCATE history'; do
    if vault -U collector -c "$command" 2>"$work/error"; then exit 1; fi
    grep -q 'permission denied' "$work/error"
done
vault -c 'SELECT * FROM history ORDER BY id' >"$work/before"
docker exec "$source_id" pg_restore --exit-on-error --clean -d postgres /tmp/older
[[ $(primary -c 'SELECT count(*) FROM fedis.audit_events') == 2 ]]
capture
expect_alert "$work/batch" 'audit history diverged within 4..7'
# Reuse IDs after rollback with different request UUIDs and the same maximum.
append 5
capture
expect_alert "$work/batch" 'audit history diverged within 4..7'
vault -c 'SELECT * FROM history ORDER BY id' >"$work/after"
cmp "$work/before" "$work/after"
[[ $(vault -c 'SELECT count(*) FROM coverage') == 3 ]]
echo 'Restored to 2 source events and rejected ID reuse. All 6 archived events unchanged.'
