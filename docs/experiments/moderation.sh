#!/usr/bin/env bash
# Synthetic, already verified activities. No HTTP, real accounts or report text.
set -euo pipefail

docker run --rm -i --network none --user postgres --cpus 2 --memory 1g \
    --tmpfs /tmp:size=512m,mode=1777 postgres:19 bash -seu <<'CONTAINER'
export PGDATA=/tmp/data PGHOST=/tmp
initdb --no-locale --encoding=UTF8 --auth-local=trust --auth-host=reject >/dev/null
pg_ctl -o "-k /tmp -c listen_addresses=''" -l /tmp/server.log -w start
trap 'pg_ctl -w -m fast stop' EXIT

psql -Xq -v ON_ERROR_STOP=1 <<'SQL'
SHOW server_version;
BEGIN;
CREATE ROLE fedis_app NOLOGIN;
CREATE ROLE decision_writer NOLOGIN;
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
CREATE TABLE staff (id int PRIMARY KEY, may_act bool NOT NULL, last_action timestamptz);
INSERT INTO staff SELECT n, true FROM generate_series(1,8) n;
CREATE TABLE reports (
    flag_uri text, target int, revision int NOT NULL DEFAULT 1, resolved_by int,
    PRIMARY KEY (flag_uri, target)
);
CREATE TABLE decisions (target int, revision int, staff_id int);
CREATE TABLE events (target int, revision int, staff_id int);
CREATE TABLE pending (target int, revision int);
GRANT INSERT (flag_uri, target) ON reports TO fedis_app;
GRANT SELECT, UPDATE (last_action) ON staff TO decision_writer;
GRANT SELECT, UPDATE (resolved_by, revision) ON reports TO decision_writer;
GRANT INSERT ON decisions, events, pending TO decision_writer;

-- Each flag has one target in this fixture. A protected write and its audit
-- event must either both commit or both roll back. The caller supplies
-- an already authenticated staff ID. No identity verification is modelled.
CREATE FUNCTION decide(who int, subject int, expected int) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    PERFORM FROM staff WHERE id = who AND may_act FOR UPDATE;
    IF NOT FOUND THEN RETURN 'forbidden'; END IF;
    UPDATE reports SET resolved_by = who, revision = revision + 1
      WHERE target = subject AND flag_uri = 'https://peer.example/flag/' || subject
        AND revision = expected AND resolved_by IS NULL;
    IF NOT FOUND THEN RETURN 'conflict'; END IF;
    INSERT INTO decisions VALUES (subject,expected,who);
    INSERT INTO events VALUES (subject,expected,who);
    INSERT INTO pending VALUES (subject,expected);
    UPDATE staff SET last_action = clock_timestamp() WHERE id = who;
    RETURN 'applied';
END $$;
ALTER FUNCTION decide(int,int,int) OWNER TO decision_writer;
REVOKE ALL ON FUNCTION decide(int,int,int) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION decide(int,int,int) TO fedis_app;
COMMIT;
SQL

# Eight deliveries of each Flag followed by eight attempts to decide each report.
cat >/tmp/flag.sql <<'SQL'
\set n :n + 1
INSERT INTO reports (flag_uri,target) VALUES ('https://peer.example/flag/' || :n,:n)
    ON CONFLICT DO NOTHING;
SQL
cat >/tmp/decide.sql <<'SQL'
\set n :n + 1
SELECT decide(:client_id + 1, :n, 1);
SQL
for operation in flag decide; do
    PGOPTIONS='-c role=fedis_app' pgbench -n --exit-on-abort -c 8 -j 2 -t 125 -D n=0 \
        -f "/tmp/$operation.sql" postgres
done

psql -Xq -v ON_ERROR_STOP=1 <<'SQL'
SET plpgsql.check_asserts = on;
SELECT (SELECT count(*) FROM reports) AS reports, (SELECT count(*) FROM decisions) AS decisions,
       (SELECT count(*) FROM events) AS events, (SELECT count(*) FROM pending) AS jobs;
DO $$
BEGIN
    ASSERT (SELECT count(*) = 125 AND bool_and(revision = 2 AND resolved_by IS NOT NULL) FROM reports);
    ASSERT (SELECT count(*) = 125 AND count(DISTINCT target) = 125 FROM decisions);
    ASSERT (SELECT count(*) = 125 AND count(DISTINCT target) = 125 FROM events);
    ASSERT (SELECT count(*) = 125 AND count(DISTINCT target) = 125 FROM pending);
    ASSERT NOT EXISTS (SELECT FROM reports r JOIN decisions d USING (target)
        JOIN events e USING (target) WHERE r.resolved_by <> d.staff_id OR d.staff_id <> e.staff_id);
END $$;

-- Reopen one report without undoing the old decision, then revoke staff access.
UPDATE reports SET revision = 3, resolved_by = NULL WHERE target = 1;
UPDATE staff SET may_act = false WHERE id = 1;
SET ROLE fedis_app;
DO $$
BEGIN
    ASSERT decide(1,1,3) = 'forbidden';
    ASSERT decide(2,1,1) = 'conflict';
    ASSERT NOT has_table_privilege('events','UPDATE');
    ASSERT NOT has_table_privilege('events','DELETE');
    ASSERT NOT has_table_privilege('events','TRUNCATE');
    ASSERT NOT has_table_privilege('events','INSERT');
    ASSERT NOT has_table_privilege('decisions','INSERT');
    ASSERT NOT has_column_privilege('staff','may_act','UPDATE');
END $$;
RESET ROLE;
REVOKE INSERT ON events FROM decision_writer;
SET ROLE fedis_app;
DO $$
BEGIN
    PERFORM decide(2,1,3);
    RAISE EXCEPTION 'missing audit write did not stop the decision';
EXCEPTION WHEN insufficient_privilege THEN
    ASSERT position('events' IN SQLERRM) > 0;
END $$;
RESET ROLE;
DO $$
BEGIN
    ASSERT (SELECT revision = 3 AND resolved_by IS NULL FROM reports WHERE target = 1);
    ASSERT (SELECT count(*) = 125 FROM decisions);
    ASSERT (SELECT count(*) = 125 FROM pending);
END $$;

-- A remote account on peer.example has three selected posts. The fourth
-- reference is no longer visible to the reporter when the job runs.
CREATE TEMP TABLE evidence (id int, reply_domain text, is_public bool, readable bool);
INSERT INTO evidence VALUES (1,'one.example',true,true), (2,'two.example',true,true),
    (3,'one.example',false,true), (4,'one.example',true,false);
CREATE FUNCTION payloads(opt_in bool, destinations text[] DEFAULT NULL)
RETURNS TABLE (destination text, ids int[], include_comment bool) LANGUAGE sql AS $$
    SELECT dest, ARRAY(
        SELECT e.id FROM evidence e WHERE e.readable
          AND (dest = 'peer.example' OR (e.reply_domain = dest AND e.is_public))
        ORDER BY e.id
    ), dest = 'peer.example'
    FROM (SELECT DISTINCT unnest(coalesce(destinations, ARRAY['peer.example'])) AS dest) d
    WHERE opt_in AND (dest = 'peer.example' OR EXISTS (
        SELECT FROM evidence e WHERE e.readable AND e.reply_domain = dest AND e.is_public
    ))
$$;
DO $$
BEGIN
    ASSERT NOT EXISTS (SELECT FROM payloads(false,ARRAY['peer.example']));
    ASSERT NOT EXISTS (SELECT FROM payloads(true,ARRAY[]::text[]));
    ASSERT (SELECT destination = 'peer.example' AND ids = ARRAY[1,2,3] AND include_comment
           FROM payloads(true));
    ASSERT (SELECT destination = 'one.example' AND ids = ARRAY[1] AND NOT include_comment
           FROM payloads(true,ARRAY['one.example','one.example','unrelated.example']));
    ASSERT (SELECT count(*) = 3 FROM payloads(true,ARRAY['peer.example','one.example','two.example']));
END $$;

-- Evaluate already normalized DNS labels once per origin. Severity increases
-- from no restriction (0) through limit (1) to suspension (2).
CREATE TABLE origins (id int PRIMARY KEY, host text NOT NULL);
INSERT INTO origins VALUES (1,'peer.example'), (2,'chat.peer.example'),
    (3,'notpeer.example'), (4,'peer.example.other');
CREATE TABLE rules (domain text PRIMARY KEY, severity int, reject_media bool, reject_reports bool);
CREATE VIEW policy AS
SELECT o.id, coalesce(max(r.severity),0) AS severity,
       coalesce(bool_or(r.reject_media),false) AS reject_media,
       coalesce(bool_or(r.reject_reports),false) AS reject_reports
FROM origins o
CROSS JOIN LATERAL (SELECT string_to_array(o.host,'.') AS labels) parts
CROSS JOIN LATERAL generate_subscripts(labels,1) n
LEFT JOIN rules r ON r.domain = array_to_string(labels[n:],'.')
GROUP BY o.id;
CREATE TABLE accounts (id int PRIMARY KEY, origin_id int, suspended bool);
INSERT INTO accounts SELECT n, 1 + (n-1) % 4, n = 1 FROM generate_series(1,10000) n;
CREATE TABLE posts AS SELECT n AS id, 1 + (n-1) % 10000 AS author FROM generate_series(1,1000000) n;
ANALYZE posts;
ANALYZE accounts;
CREATE VIEW visible AS SELECT p.id FROM posts p JOIN accounts a ON a.id = p.author
    JOIN policy d ON d.id = a.origin_id WHERE NOT a.suspended AND d.severity < 2;
INSERT INTO rules VALUES ('chat.peer.example',0,true,false);
SELECT count(*) AS before_block FROM visible;
INSERT INTO rules VALUES ('peer.example',2,false,true);
SELECT count(*) AS during_block FROM visible;
DO $$
BEGIN
    ASSERT (SELECT severity = 2 AND reject_reports AND reject_media FROM policy WHERE id = 2);
    ASSERT (SELECT bool_and(severity = 0 AND NOT reject_reports) FROM policy WHERE id IN (3,4));
    ASSERT (SELECT count(*) = 500000 FROM visible);
END $$;
DELETE FROM rules WHERE domain = 'peer.example';
SELECT count(*) AS after_unblock FROM visible;
DO $$
BEGIN
    ASSERT (SELECT severity = 0 AND NOT reject_reports AND reject_media FROM policy WHERE id = 2);
    ASSERT (SELECT count(*) = 999900 FROM visible);
    ASSERT (SELECT count(*) = 1000000 FROM posts);
END $$;
SQL
CONTAINER
