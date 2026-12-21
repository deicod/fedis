#!/usr/bin/env bash
# Only transaction ordering is under test. Integers stand for verified grants.
# There are no passwords, OAuth credentials or HTTP endpoints in this fixture.
set -euo pipefail

docker run --rm -i --network none --user postgres --cpus 2 --memory 1g \
    --tmpfs /tmp:size=512m,mode=1777 postgres:19 bash -seu <<'CONTAINER'
export PGDATA=/tmp/data PGHOST=/tmp
initdb --no-locale --encoding=UTF8 --auth-local=trust --auth-host=reject >/dev/null
pg_ctl -o "-k /tmp -c listen_addresses=''" -l /tmp/server.log -w start
trap 'pg_ctl -w -m fast stop' EXIT

psql -Xq -v ON_ERROR_STOP=1 <<'SQL'
SHOW server_version;
CREATE TABLE memberships (
    id integer PRIMARY KEY,
    user_id integer NOT NULL,
    account_id integer NOT NULL,
    role text NOT NULL,
    UNIQUE (user_id, account_id)
);
CREATE TABLE codes (
    id integer PRIMARY KEY,
    membership_id integer NOT NULL REFERENCES memberships,
    consumed boolean NOT NULL DEFAULT false,
    revoked boolean NOT NULL DEFAULT false
);
CREATE TABLE tokens (
    code_id integer PRIMARY KEY REFERENCES codes,
    membership_id integer NOT NULL REFERENCES memberships,
    revoked boolean NOT NULL DEFAULT false
);
CREATE INDEX codes_member ON codes (membership_id);
CREATE INDEX tokens_member ON tokens (membership_id);
CREATE TABLE outcomes (code_id integer, result text NOT NULL);

-- Memberships 1 to 500 are demoted. Keep two independent authorizations
-- for the same user on a different profile and a teammate on profile 1.
INSERT INTO memberships SELECT n, 1, n, 'manager' FROM generate_series(1, 500) n;
INSERT INTO memberships VALUES (501, 1, 501, 'owner'), (502, 2, 1, 'owner');
INSERT INTO codes (id, membership_id) SELECT id, id FROM memberships;
INSERT INTO codes (id, membership_id) VALUES (503, 501);

-- Called after checking the client, redirect URI and any required PKCE proof.
CREATE FUNCTION exchange(requested integer) RETURNS text LANGUAGE plpgsql AS $$
DECLARE
    member integer;
    grant_row codes;
BEGIN
    SELECT membership_id INTO STRICT member FROM codes WHERE id = requested;
    PERFORM 1 FROM memberships WHERE id = member FOR SHARE;
    IF NOT FOUND THEN RETURN 'invalid'; END IF;
    SELECT * INTO grant_row FROM codes
    WHERE id = requested AND membership_id = member FOR UPDATE;
    IF NOT FOUND OR grant_row.revoked THEN RETURN 'invalid'; END IF;
    IF grant_row.consumed THEN
        UPDATE tokens SET revoked = true WHERE code_id = requested;
        RETURN 'reused';
    END IF;
    UPDATE codes SET consumed = true WHERE id = requested;
    INSERT INTO tokens (code_id, membership_id) VALUES (requested, member);
    RETURN 'issued';
END $$;
SELECT exchange(501), exchange(502);
-- An aborted exchange must leave the code usable and no token behind.
BEGIN;
SELECT exchange(503);
ROLLBACK;
SQL

cat >/tmp/change.sql <<'SQL'
\set n :n + 1
BEGIN ISOLATION LEVEL READ COMMITTED;
\if (:client_id + :n) % 2 = 0
    INSERT INTO outcomes VALUES (:n, exchange(:n));
\else
    SELECT id FROM memberships WHERE id = :n FOR UPDATE;
    UPDATE memberships SET role = 'editor' WHERE id = :n;
    UPDATE codes SET revoked = true WHERE membership_id = :n AND NOT consumed;
    UPDATE tokens SET revoked = true WHERE membership_id = :n;
\endif
COMMIT;
SQL
pgbench -n --exit-on-abort -c 2 -j 2 -t 500 -D n=0 -f /tmp/change.sql postgres

# Simultaneous retries of one already verified exchange.
echo 'INSERT INTO outcomes VALUES (503, exchange(503));' >/tmp/retry.sql
pgbench -n --exit-on-abort -c 8 -j 2 -t 1 -f /tmp/retry.sql postgres

psql -Xq -v ON_ERROR_STOP=1 <<'SQL'
SET plpgsql.check_asserts = on;
DO $$
BEGIN
    ASSERT (SELECT count(*) = 500 FROM memberships WHERE role = 'editor');
    ASSERT (SELECT count(DISTINCT code_id) = 500 FROM outcomes WHERE code_id <= 500);
    ASSERT NOT EXISTS (
        SELECT FROM outcomes o LEFT JOIN tokens t USING (code_id)
        WHERE code_id <= 500 AND ((o.result = 'issued') <> (t.code_id IS NOT NULL)
              OR o.result NOT IN ('issued', 'invalid'))
    );
    ASSERT NOT EXISTS (SELECT FROM codes WHERE NOT consumed AND NOT revoked);
    ASSERT (SELECT count(*) = 1 FROM outcomes WHERE code_id = 503 AND result = 'issued');
    ASSERT (SELECT count(*) = 7 FROM outcomes WHERE code_id = 503 AND result = 'reused');
    ASSERT (SELECT revoked FROM tokens WHERE code_id = 503);
    ASSERT (SELECT array_agg(code_id ORDER BY code_id) = ARRAY[501, 502]
            FROM tokens WHERE NOT revoked);
END $$;
SELECT result, count(*) FROM outcomes WHERE code_id <= 500 GROUP BY result;
SELECT result, count(*) FROM outcomes WHERE code_id = 503 GROUP BY result;
SELECT code_id, membership_id FROM tokens WHERE NOT revoked ORDER BY code_id;
SQL
CONTAINER
