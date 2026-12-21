#!/usr/bin/env bash
# Synthetic attachment metadata only. No HTTP, codecs or object storage.
set -euo pipefail

docker run --rm -i --network none --user postgres --cpus 2 --memory 1g \
    --tmpfs /tmp:size=512m,mode=1777 postgres:19 bash -seu <<'CONTAINER'
export PGDATA=/tmp/data PGHOST=/tmp
initdb --no-locale --encoding=UTF8 --auth-local=trust --auth-host=reject >/dev/null
pg_ctl -o "-k /tmp -c listen_addresses=''" -l /tmp/server.log -w start
trap 'pg_ctl -w -m fast stop' EXIT

psql -Xq -v ON_ERROR_STOP=1 <<'SQL'
SHOW server_version;
-- Each ID identifies one version, fetch source and authorization context.
-- Access rows stand in for the result of the current post visibility check.
CREATE TABLE sources (id int PRIMARY KEY, retired bool DEFAULT false, object_key text);
CREATE TABLE readers (source_id int, reader int, PRIMARY KEY (source_id, reader));
CREATE TABLE jobs (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind text NOT NULL, work_id int NOT NULL REFERENCES sources,
    generation int NOT NULL DEFAULT 0, lease_until timestamptz,
    UNIQUE (kind, work_id)
);
INSERT INTO sources (id) VALUES (1), (2);
INSERT INTO readers VALUES (1, 10), (2, 10);

CREATE FUNCTION request_file(sid int, viewer int) RETURNS text LANGUAGE plpgsql AS $$
DECLARE
    cached_key text;
BEGIN
    SELECT s.object_key INTO cached_key FROM sources s JOIN readers r ON r.source_id = s.id
    WHERE s.id = sid AND NOT s.retired AND r.reader = viewer;
    IF NOT FOUND THEN RETURN 'hidden'; END IF;
    IF cached_key IS NOT NULL THEN RETURN cached_key; END IF;
    INSERT INTO jobs (kind, work_id) VALUES ('fetch', sid) ON CONFLICT DO NOTHING;
    RETURN 'pending';
END $$;

-- A successful claim has already committed. Discard obsolete work even if
-- its lease is valid. An expired worker must leave the new owner's job alone.
CREATE FUNCTION finish_fetch(jid bigint, token int, new_key text) RETURNS bool
LANGUAGE plpgsql AS $$
DECLARE
    sid int;
BEGIN
    DELETE FROM jobs WHERE id = jid AND generation = token
      AND lease_until > clock_timestamp() RETURNING work_id INTO sid;
    IF NOT FOUND THEN RETURN false; END IF;
    UPDATE sources SET object_key = new_key
    WHERE id = sid AND NOT retired AND object_key IS NULL;
    RETURN FOUND;
END $$;

-- All 500 local uploads are ready and eligible for orphan cleanup.
CREATE TABLE uploads (id int PRIMARY KEY, state text DEFAULT 'ready');
INSERT INTO uploads (id) SELECT generate_series(1, 500);
CREATE TABLE post_media (id int PRIMARY KEY REFERENCES uploads);
CREATE TABLE pending_deletes (id int PRIMARY KEY REFERENCES uploads);

SET plpgsql.check_asserts = on;
DO $$
BEGIN
    ASSERT request_file(1, 20) = 'hidden';
    ASSERT NOT EXISTS (SELECT FROM jobs);
END $$;
SQL

cat >/tmp/miss.sql <<'SQL'
SELECT request_file(1, 10);
SQL
pgbench -n --exit-on-abort -c 8 -j 2 -t 125 -f /tmp/miss.sql postgres

# Two sessions try both operations on every upload, alternating their roles.
cat >/tmp/draft.sql <<'SQL'
\set n :n + 1
\if (:client_id + :n) % 2 = 0
    WITH won AS (
        UPDATE uploads SET state = 'attached' WHERE id = :n AND state = 'ready' RETURNING id
    ) INSERT INTO post_media SELECT id FROM won;
\else
    WITH won AS (
        UPDATE uploads SET state = 'retired' WHERE id = :n AND state = 'ready' RETURNING id
    ) INSERT INTO pending_deletes SELECT id FROM won;
\endif
SQL
pgbench -n --exit-on-abort -c 2 -j 2 -t 500 -D n=0 -f /tmp/draft.sql postgres

psql -Xq -v ON_ERROR_STOP=1 <<'SQL'
SET plpgsql.check_asserts = on;
SELECT count(*) AS pending_fetches FROM jobs;
SELECT state, count(*) FROM uploads GROUP BY state ORDER BY state;
DO $$
DECLARE
    jid bigint;
BEGIN
    ASSERT (SELECT count(*) = 1 FROM jobs);
    UPDATE jobs SET generation = 1, lease_until = clock_timestamp() - interval '1 second'
    WHERE work_id = 1 RETURNING id INTO STRICT jid;
    ASSERT NOT finish_fetch(jid, 1, 'expired');
    UPDATE jobs SET generation = 2, lease_until = clock_timestamp() + interval '1 minute'
    WHERE id = jid;
    ASSERT NOT finish_fetch(jid, 1, 'stale');
    ASSERT finish_fetch(jid, 2, 'current');
    ASSERT request_file(1, 10) = 'current';
    ASSERT request_file(1, 20) = 'hidden';
    DELETE FROM readers WHERE source_id = 1 AND reader = 10;
    ASSERT request_file(1, 10) = 'hidden';
    ASSERT (SELECT object_key = 'current' FROM sources WHERE id = 1);
    ASSERT NOT EXISTS (SELECT FROM jobs);

    ASSERT request_file(2, 10) = 'pending';
    UPDATE jobs SET generation = 1, lease_until = clock_timestamp() + interval '1 minute'
    WHERE work_id = 2 RETURNING id INTO STRICT jid;
    UPDATE sources SET retired = true WHERE id = 2;
    ASSERT NOT finish_fetch(jid, 1, 'too-late');
    ASSERT (SELECT object_key IS NULL FROM sources WHERE id = 2);
    ASSERT request_file(2, 10) = 'hidden';
    ASSERT NOT EXISTS (SELECT FROM jobs);

    ASSERT (SELECT count(*) FROM post_media) + (SELECT count(*) FROM pending_deletes) = 500;
    ASSERT NOT EXISTS (SELECT FROM post_media JOIN pending_deletes USING (id));
    ASSERT NOT EXISTS (SELECT FROM uploads WHERE state = 'ready');
END $$;
SQL
CONTAINER
