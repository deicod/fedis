#!/usr/bin/env bash
# PostgreSQL state transitions after signature, identity and audience checks.
# Synthetic data only. No HTTP, DNS or external delivery.
set -euo pipefail

docker run --rm -i --network none --user postgres --cpus 2 --memory 2g \
    --tmpfs /tmp:size=1024m,mode=1777 postgres:19 bash -seu <<'CONTAINER'
export PGDATA=/tmp/data PGHOST=/tmp
initdb --no-locale --encoding=UTF8 --auth-local=trust --auth-host=reject >/dev/null
pg_ctl -o "-k /tmp -c listen_addresses=''" -l /tmp/server.log -w start
trap 'pg_ctl -w -m fast stop' EXIT

psql -Xq -v ON_ERROR_STOP=1 <<'SQL'
SHOW server_version;
-- One lockable row per URI. An early Delete cannot assign ownership.
CREATE TABLE objects (uri text PRIMARY KEY, author bigint, revision int);
CREATE TABLE tombstones (actor bigint, uri text, PRIMARY KEY (actor, uri));
CREATE TABLE activities (
    id text PRIMARY KEY, actor bigint, kind text, uri text, revision int
);
CREATE TABLE recipients (uri text, account bigint, PRIMARY KEY (uri, account));
CREATE TABLE results (outcome text);

-- Integer revisions stand for a known order of changes in this fixture.
-- target represents an independently authorized local recipient.
CREATE FUNCTION apply_note(event_id text, sender bigint, verb text, note text,
                           version_no int, target bigint DEFAULT NULL)
RETURNS text LANGUAGE plpgsql AS $$
DECLARE
    current_note objects;
    first_receipt boolean;
BEGIN
    INSERT INTO objects (uri) VALUES (note) ON CONFLICT DO NOTHING;
    SELECT * INTO STRICT current_note FROM objects WHERE uri = note FOR UPDATE;
    IF current_note.author <> sender THEN RETURN 'wrong owner'; END IF;
    IF EXISTS (SELECT FROM tombstones WHERE actor = sender AND uri = note) THEN
        RETURN 'deleted';
    END IF;
    IF verb = 'Update' AND current_note.author IS NULL THEN RETURN 'defer'; END IF;

    INSERT INTO activities VALUES (event_id, sender, verb, note, version_no)
    ON CONFLICT DO NOTHING;
    first_receipt := FOUND;
    IF NOT first_receipt AND NOT EXISTS (
        SELECT FROM activities WHERE id = event_id AND actor = sender
          AND kind = verb AND uri = note AND revision = version_no
    ) THEN RETURN 'conflict'; END IF;

    CASE verb
    WHEN 'Create' THEN
        IF current_note.author IS NULL THEN
            UPDATE objects SET author = sender, revision = version_no WHERE uri = note;
        ELSIF current_note.revision <> version_no THEN
            RETURN 'stale';
        END IF;
        IF target IS NOT NULL THEN
            INSERT INTO recipients VALUES (note, target) ON CONFLICT DO NOTHING;
        END IF;
        IF current_note.author IS NOT NULL THEN RETURN 'duplicate'; END IF;
    WHEN 'Update' THEN
        IF NOT first_receipt OR current_note.revision >= version_no THEN RETURN 'stale'; END IF;
        UPDATE objects SET revision = version_no WHERE uri = note;
    WHEN 'Delete' THEN
        INSERT INTO tombstones VALUES (sender, note);
        UPDATE objects SET revision = NULL WHERE uri = note;
        DELETE FROM recipients WHERE uri = note;
    ELSE RAISE EXCEPTION 'Unexpected activity';
    END CASE;
    RETURN 'applied';
END $$;
SQL

# Eight sessions, one activity, two eligible local inboxes.
cat >/tmp/repeat.sql <<'SQL'
INSERT INTO results SELECT apply_note('https://peer.example/create/1', 1, 'Create',
    'https://peer.example/notes/1', 1, 10 + :client_id % 2);
SQL
pgbench -n --exit-on-abort -c 8 -j 2 -t 1 -f /tmp/repeat.sql postgres

# Two sessions submit a Create and a Delete for each of 500 distinct notes.
cat >/tmp/order.sql <<'SQL'
\set n :n + 1
\if (:client_id + :n) % 2 = 0
    SELECT apply_note('https://peer.example/c/' || :n, 1, 'Create',
                      'https://peer.example/race/' || :n, 1, 10);
\else
    SELECT apply_note('https://peer.example/d/' || :n, 1, 'Delete',
                      'https://peer.example/race/' || :n, 0);
\endif
SQL
pgbench -n --exit-on-abort -c 2 -j 2 -t 500 -D n=0 -f /tmp/order.sql postgres

psql -Xq -v ON_ERROR_STOP=1 <<'SQL'
SET plpgsql.check_asserts = on;
SELECT outcome, count(*) FROM results GROUP BY outcome;
SELECT count(*) FILTER (WHERE author IS NULL) AS delete_first,
       count(*) FILTER (WHERE author IS NOT NULL) AS create_first
FROM objects WHERE uri LIKE '%/race/%';
DO $$
DECLARE
    note text := 'https://peer.example/notes/1';
    other_note text := 'https://peer.example/notes/2';
BEGIN
    ASSERT (SELECT count(*) = 1 FROM results WHERE outcome = 'applied');
    ASSERT (SELECT count(*) = 7 FROM results WHERE outcome = 'duplicate');
    ASSERT (SELECT array_agg(account ORDER BY account) = ARRAY[10,11]::bigint[]
            FROM recipients WHERE uri = note);
    ASSERT (SELECT count(*) = 500 FROM tombstones WHERE uri LIKE '%/race/%' AND actor = 1);
    ASSERT NOT EXISTS (SELECT FROM objects WHERE uri LIKE '%/race/%' AND revision IS NOT NULL);
    ASSERT NOT EXISTS (SELECT FROM recipients WHERE uri LIKE '%/race/%');
    ASSERT apply_note('https://peer.example/create/1', 1, 'Create', note, 2, 12) = 'conflict';
    ASSERT NOT EXISTS (SELECT FROM recipients WHERE account = 12);
    ASSERT apply_note('foreign-edit', 2, 'Update', note, 9) = 'wrong owner';
    ASSERT apply_note('foreign-delete', 2, 'Delete', note, 0) = 'wrong owner';
    ASSERT apply_note('edit-3', 1, 'Update', note, 3) = 'applied';
    ASSERT apply_note('edit-2', 1, 'Update', note, 2) = 'stale';
    ASSERT (SELECT revision = 3 FROM objects WHERE uri = note);
    ASSERT apply_note('remove', 1, 'Delete', note, 0) = 'applied';
    ASSERT apply_note('late-create', 1, 'Create', note, 1, 10) = 'deleted';
    ASSERT apply_note('late-edit', 1, 'Update', note, 4) = 'deleted';
    ASSERT NOT EXISTS (SELECT FROM recipients);
    ASSERT apply_note('early-edit', 1, 'Update', other_note, 2) = 'defer';
    ASSERT apply_note('early-delete', 2, 'Delete', other_note, 0) = 'applied';
    ASSERT apply_note('owner-create', 1, 'Create', other_note, 1, 10) = 'applied';
    ASSERT apply_note('early-edit', 1, 'Update', other_note, 2) = 'applied';
END $$;

-- Each origin has two shared endpoints and one personal-only follower.
CREATE TEMP TABLE followers AS
SELECT n AS account, host, host || '/users/' || n || '/inbox' AS personal,
       CASE WHEN n % 1000 <> 0 THEN host || '/shared/' || (n % 2) END AS shared
FROM (SELECT n, 'https://peer-' || ((n-1) / 1000) || '.example' AS host
      FROM generate_series(1, 1000000) n) f;
CREATE TABLE sends (activity int, inbox text, PRIMARY KEY (activity, inbox));
INSERT INTO sends SELECT DISTINCT 1, coalesce(shared, personal) FROM followers;
-- Replay expansion and ensure the same destinations are retained.
INSERT INTO sends SELECT DISTINCT 1, coalesce(shared, personal) FROM followers
ON CONFLICT DO NOTHING;
INSERT INTO sends SELECT 2, personal FROM followers WHERE account IN (2, 4);
DO $$
BEGIN
    ASSERT (SELECT count(*) = 3000 FROM sends WHERE activity = 1);
    ASSERT (SELECT count(*) = 2000 FROM sends WHERE activity = 1 AND inbox LIKE '%/shared/%');
    ASSERT (SELECT count(*) = 1000 FROM sends WHERE activity = 1 AND inbox LIKE '%/users/%');
    ASSERT (SELECT count(*) = 2 AND bool_and(inbox LIKE '%/users/%') FROM sends WHERE activity = 2);
END $$;
SELECT activity, count(*) AS endpoints FROM sends GROUP BY activity ORDER BY activity;
SQL
CONTAINER
