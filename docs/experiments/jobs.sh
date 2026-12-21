#!/usr/bin/env bash
# From the repository root, run: bash docs/experiments/jobs.sh
# All sessions and data stay inside a disposable PostgreSQL 19 container.
set -euo pipefail

docker run --rm -i --network none --user postgres --cpus 2 --memory 1g \
    --tmpfs /tmp:size=512m,mode=1777 postgres:19 bash -seu <<'CONTAINER'
export PGDATA=/tmp/data PGHOST=/tmp
initdb --no-locale --encoding=UTF8 --auth-local=trust --auth-host=reject >/dev/null
pg_ctl -o "-k /tmp -c listen_addresses=''" -l /tmp/server.log -w start
trap 'pg_ctl -w -m fast stop' EXIT

psql -Xq -v ON_ERROR_STOP=1 <<'SQL'
SHOW server_version;
CREATE TABLE jobs (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind text NOT NULL,
    work_id bigint NOT NULL,
    run_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    lease_until timestamptz,
    generation bigint NOT NULL DEFAULT 0,
    UNIQUE (kind, work_id)
);
CREATE INDEX jobs_due ON jobs (kind, (coalesce(lease_until, run_at)), id);

-- The caller commits the claim before starting work. Lease length is a fixture.
CREATE FUNCTION claim(queue_name text, slots integer) RETURNS SETOF jobs
LANGUAGE sql AS $$
    WITH picked AS (
        SELECT id FROM jobs
        WHERE kind = queue_name
          AND coalesce(lease_until, run_at) <= statement_timestamp()
        ORDER BY coalesce(lease_until, run_at), id
        LIMIT slots FOR UPDATE SKIP LOCKED
    )
    UPDATE jobs j SET lease_until = clock_timestamp() + interval '5 minutes',
                      generation = j.generation + 1
    FROM picked WHERE j.id = picked.id
    RETURNING j.*;
$$;

CREATE FUNCTION finish(job_id bigint, token bigint) RETURNS bigint
LANGUAGE sql AS $$
    DELETE FROM jobs WHERE id = job_id AND generation = token
                       AND lease_until > clock_timestamp()
    RETURNING id;
$$;

-- The test log rejects repeated claims for the same work during a live lease.
CREATE TABLE claimed (work_id bigint PRIMARY KEY, client integer NOT NULL);
INSERT INTO jobs (kind, work_id) SELECT 'home', n FROM generate_series(1, 16000) n;
ANALYZE jobs;
SQL

cat >/tmp/claim.sql <<'SQL'
INSERT INTO claimed SELECT work_id, :client_id FROM claim('home', 16);
SQL
pgbench -n --exit-on-abort -c 8 -j 2 -t 125 -f /tmp/claim.sql postgres

psql -Xq -v ON_ERROR_STOP=1 <<'SQL'
SET plpgsql.check_asserts = on;
DO $$
BEGIN
    ASSERT (SELECT count(*) = 16000 AND count(DISTINCT client) = 8 FROM claimed);
    ASSERT (SELECT count(*) = 16000 FROM jobs WHERE generation = 1);
    ASSERT NOT EXISTS (SELECT FROM claim('home', 1));
END $$;
SELECT count(*) AS unique_claims, count(DISTINCT client) AS clients FROM claimed;

-- Compare allocating eight slots by oldest item and by distinct ready origin.
-- The fixture has one inbox per origin and models scheduling only.
CREATE TABLE deliveries (
    origin_id bigint,
    activity_id bigint,
    run_at timestamptz NOT NULL,
    PRIMARY KEY (origin_id, activity_id)
);
INSERT INTO deliveries SELECT 1, n, now() - interval '1 hour' FROM generate_series(1, 10000) n;
INSERT INTO deliveries SELECT n, 1, now() FROM generate_series(2, 8) n;
SELECT count(DISTINCT origin_id) AS origins_in_first_eight_items
FROM (SELECT origin_id FROM deliveries ORDER BY run_at, activity_id LIMIT 8) first_items;
INSERT INTO jobs (kind, work_id, run_at)
SELECT 'deliver', origin_id, min(run_at) FROM deliveries GROUP BY origin_id;

-- Commit a claim and end this session without acknowledging it.
CREATE TABLE abandoned AS SELECT * FROM claim('deliver', 1);
SQL

psql -Xq -v ON_ERROR_STOP=1 <<'SQL'
SET plpgsql.check_asserts = on;
DO $$
DECLARE
    lost jobs;
    healthy jobs;
    recovered jobs;
    served integer := 0;
BEGIN
    SELECT * INTO STRICT lost FROM abandoned;
    ASSERT lost.work_id = 1;
    FOR healthy IN SELECT * FROM claim('deliver', 7) LOOP
        ASSERT healthy.work_id BETWEEN 2 AND 8;
        DELETE FROM deliveries WHERE origin_id = healthy.work_id;
        ASSERT FOUND;
        ASSERT finish(healthy.id, healthy.generation) = healthy.id;
        served := served + 1;
    END LOOP;
    ASSERT served = 7;
    ASSERT NOT EXISTS (SELECT FROM claim('deliver', 1));
    RAISE NOTICE 'Served % other origins while origin 1 held a lease', served;

    -- Move just the lease into the past to avoid a wall-clock sleep.
    UPDATE jobs SET lease_until = statement_timestamp() - interval '1 second'
    WHERE id = lost.id;
    ASSERT finish(lost.id, lost.generation) IS NULL;
    SELECT * INTO STRICT recovered FROM claim('deliver', 1);
    ASSERT recovered.id = lost.id AND recovered.generation = lost.generation + 1;
    ASSERT finish(lost.id, lost.generation) IS NULL;

    -- A scheduled retry releases ownership immediately and stays invisible.
    UPDATE jobs SET run_at = statement_timestamp() + interval '1 hour', lease_until = NULL
    WHERE id = recovered.id AND generation = recovered.generation
      AND lease_until > clock_timestamp();
    ASSERT FOUND;
    ASSERT finish(recovered.id, recovered.generation) IS NULL;
    ASSERT NOT EXISTS (SELECT FROM claim('deliver', 1));
    RAISE NOTICE 'Origin isolation, recovery, stale completion and retry delay passed';
END $$;

-- For each new origin, race completion of the last send against a new arrival.
INSERT INTO deliveries SELECT n, 1, now() FROM generate_series(101, 600) n;
INSERT INTO jobs (kind, work_id) SELECT 'deliver', n FROM generate_series(101, 600) n;
CREATE TABLE owners AS SELECT id, generation, work_id FROM claim('deliver', 500);
SQL

cat >/tmp/arrival.sql <<'SQL'
\set origin :origin + 1
BEGIN ISOLATION LEVEL READ COMMITTED;
\if (:client_id + :origin) % 2 = 0
    INSERT INTO jobs (kind, work_id) VALUES ('deliver', :origin)
    ON CONFLICT (kind, work_id) DO UPDATE SET run_at = least(jobs.run_at, excluded.run_at);
    INSERT INTO deliveries VALUES (:origin, 2, now());
\else
    SELECT j.id AS job_id FROM jobs j JOIN owners o USING (id, generation)
    WHERE o.work_id = :origin AND j.lease_until > clock_timestamp()
    FOR UPDATE OF j \gset
    DELETE FROM deliveries WHERE origin_id = :origin AND activity_id = 1;
    DELETE FROM jobs WHERE id = :job_id
      AND NOT EXISTS (SELECT FROM deliveries WHERE origin_id = :origin);
    UPDATE jobs SET lease_until = NULL, run_at = clock_timestamp() WHERE id = :job_id;
\endif
COMMIT;
SQL
pgbench -n --exit-on-abort -c 2 -j 2 -t 500 -D origin=100 -f /tmp/arrival.sql postgres

psql -Xq -v ON_ERROR_STOP=1 <<'SQL'
SET plpgsql.check_asserts = on;
DO $$
BEGIN
    ASSERT NOT EXISTS (SELECT FROM deliveries WHERE origin_id >= 101 AND activity_id = 1);
    ASSERT (SELECT count(*) = 500 FROM deliveries d JOIN jobs j ON j.work_id = d.origin_id
            WHERE d.origin_id BETWEEN 101 AND 600 AND d.activity_id = 2 AND j.kind = 'deliver'
              AND j.lease_until IS NULL AND j.run_at <= statement_timestamp());
    RAISE NOTICE 'All 500 new deliveries have a ready job';
END $$;
SQL
CONTAINER
