#!/usr/bin/env bash
# Synthetic event IDs and permissions. No user data, credentials or Web Push traffic.
set -euo pipefail

docker run --rm -i --network none --user postgres --cpus 2 --memory 1g \
    --tmpfs /tmp:size=512m,mode=1777 postgres:19 bash -seu <<'CONTAINER'
export PGDATA=/tmp/data PGHOST=/tmp
initdb --no-locale --encoding=UTF8 --auth-local=trust --auth-host=reject >/dev/null
pg_ctl -o "-k /tmp -c listen_addresses=''" -l /tmp/server.log -w start
trap 'pg_ctl -w -m fast stop' EXIT

psql -Xq -v ON_ERROR_STOP=1 <<'SQL'
SHOW server_version;
CREATE TABLE inboxes (id bigint PRIMARY KEY);
INSERT INTO inboxes VALUES (10),(20);
CREATE TABLE members (
    id int PRIMARY KEY, account bigint, can_dm bool, active bool DEFAULT true,
    last_read bigint DEFAULT 0, cleared_through bigint DEFAULT 0
);
INSERT INTO members (id,account,can_dm) VALUES (1,10,true),(2,10,false),(3,20,true);
CREATE TABLE tokens (id int PRIMARY KEY, member int REFERENCES members, live bool DEFAULT true);
INSERT INTO tokens (id,member) VALUES (11,1),(12,1),(21,2),(31,3);
CREATE TABLE subscriptions (token int PRIMARY KEY REFERENCES tokens, revision int, enabled bool);
INSERT INTO subscriptions SELECT id,1,true FROM tokens;
CREATE TABLE notifications (
    id bigint GENERATED ALWAYS AS IDENTITY (CACHE 1) PRIMARY KEY,
    account bigint NOT NULL, kind text NOT NULL, source_id bigint NOT NULL,
    sender bigint NOT NULL, post_id bigint NOT NULL, private bool NOT NULL,
    filtered bool NOT NULL, group_hour int,
    UNIQUE (account,kind,source_id)
);
CREATE INDEX latest ON notifications (account,kind,post_id,id DESC) WHERE group_hour IS NOT NULL;
CREATE TABLE blocks (account bigint, sender bigint, PRIMARY KEY (account,sender));
CREATE TABLE dismissed (member int, notification bigint, PRIMARY KEY (member,notification));
CREATE TABLE pending (notification bigint, token int, revision int, PRIMARY KEY (notification,token));

-- Apply visibility before computing group counts or push eligibility.
CREATE VIEW visible AS
SELECT m.id AS member, n.*, n.id > m.last_read AS unread,
       coalesce(n.kind || '-' || n.post_id || '-' || n.group_hour,'ungrouped-' || n.id) AS group_key
FROM members m JOIN notifications n ON n.account = m.account
WHERE m.active AND (NOT n.private OR m.can_dm) AND NOT n.filtered AND n.id > m.cleared_through
  AND NOT EXISTS (SELECT FROM blocks b WHERE b.account = n.account AND b.sender = n.sender)
  AND NOT EXISTS (SELECT FROM dismissed d WHERE d.member = m.id AND d.notification = n.id);
CREATE VIEW eligible AS
SELECT v.id AS notification, t.id AS token, s.revision
FROM visible v JOIN tokens t ON t.member = v.member JOIN subscriptions s ON s.token = t.id
WHERE t.live AND s.enabled;
CREATE VIEW sendable AS SELECT * FROM pending JOIN eligible USING (notification,token,revision);

-- Only favourites and mentions in this fixture. Use local event hours.
CREATE FUNCTION record_event(recipient bigint, kind_name text, event_id bigint, actor bigint,
    target bigint, utc_hour int, disposition text DEFAULT 'accept', dm bool DEFAULT false)
RETURNS bigint LANGUAGE plpgsql AS $$
DECLARE
    nid bigint;
    anchor int;
BEGIN
    IF disposition = 'drop' THEN RETURN NULL; END IF;
    PERFORM FROM inboxes WHERE id = recipient FOR UPDATE;
    IF NOT FOUND THEN RAISE EXCEPTION 'missing inbox'; END IF;
    IF kind_name = 'favourite' AND disposition = 'accept' THEN
        SELECT group_hour INTO anchor FROM notifications
        WHERE account = recipient AND kind = kind_name AND post_id = target AND group_hour IS NOT NULL
        ORDER BY id DESC LIMIT 1;
        IF anchor IS NULL OR utc_hour < anchor OR utc_hour >= anchor + 12 THEN anchor := utc_hour; END IF;
    END IF;
    INSERT INTO notifications (account,kind,source_id,sender,post_id,private,filtered,group_hour)
    VALUES (recipient,kind_name,event_id,actor,target,dm,disposition = 'filter',anchor)
    ON CONFLICT DO NOTHING RETURNING id INTO nid;
    IF nid IS NOT NULL THEN
        INSERT INTO pending SELECT * FROM eligible WHERE notification = nid;
    END IF;
    RETURN nid;
END $$;
SQL

cat >/tmp/repeat.sql <<'SQL'
\set n :n + 1
SELECT record_event(10,'favourite',:n,1000 + :n,77,100);
SQL
pgbench -n --exit-on-abort -c 8 -j 2 -t 125 -D n=0 -f /tmp/repeat.sql postgres

psql -Xq -v ON_ERROR_STOP=1 <<'SQL'
SET plpgsql.check_asserts = on;
SELECT count(*) AS stored, count(DISTINCT group_hour) AS groups,
       (SELECT count(*) FROM pending) AS push_jobs FROM notifications;
DO $$
DECLARE
    dm_id bigint;
    new_id bigint;
BEGIN
    ASSERT (SELECT count(*) = 125 AND min(group_hour) = 100 AND max(group_hour) = 100 FROM notifications);
    ASSERT (SELECT count(*) = 375 FROM pending);
    ASSERT (SELECT count(DISTINCT group_key) = 1 FROM visible WHERE member = 1);
    ASSERT NOT EXISTS (SELECT FROM visible WHERE member = 3);
    UPDATE members SET last_read = (SELECT max(id) FROM visible WHERE member = 1) WHERE id = 1;
    ASSERT NOT EXISTS (SELECT FROM visible WHERE member = 1 AND unread);
    ASSERT (SELECT count(*) = 125 FROM visible WHERE member = 2 AND unread);
    PERFORM record_event(10,'favourite',126,1126,77,111);
    PERFORM record_event(10,'favourite',127,1127,77,112);
    ASSERT (SELECT count(*) = 126 FROM visible WHERE member = 1 AND group_hour = 100);
    ASSERT (SELECT count(DISTINCT group_key) = 2 FROM visible WHERE member = 1 AND unread);
    INSERT INTO blocks VALUES (10,1127);
    ASSERT NOT EXISTS (SELECT FROM visible WHERE group_hour = 112);
    ASSERT NOT EXISTS (SELECT FROM sendable WHERE notification IN
        (SELECT id FROM notifications WHERE sender = 1127));
    INSERT INTO dismissed SELECT member,id FROM visible WHERE member = 1 AND group_hour = 100;
    ASSERT NOT EXISTS (SELECT FROM visible WHERE member = 1);
    ASSERT (SELECT count(*) = 126 FROM visible WHERE member = 2);

    ASSERT record_event(10,'mention',128,1128,78,113,'drop') IS NULL;
    new_id := record_event(10,'mention',129,1129,79,113,'filter');
    ASSERT (SELECT filtered AND group_hour IS NULL FROM notifications WHERE id = new_id);
    ASSERT NOT EXISTS (SELECT FROM pending WHERE notification = new_id);
    dm_id := record_event(10,'mention',130,1130,80,113,'accept',true);
    ASSERT (SELECT array_agg(member) = ARRAY[1] FROM visible WHERE id = dm_id);
    ASSERT (SELECT array_agg(token ORDER BY token) = ARRAY[11,12] FROM sendable WHERE notification = dm_id);
    UPDATE subscriptions SET revision = 2 WHERE token = 11;
    DELETE FROM subscriptions WHERE token = 11 AND revision = 1;
    ASSERT (SELECT revision = 2 FROM subscriptions WHERE token = 11);
    ASSERT (SELECT array_agg(token) = ARRAY[12] FROM sendable WHERE notification = dm_id);
    UPDATE tokens SET live = false WHERE id = 12;
    ASSERT NOT EXISTS (SELECT FROM sendable WHERE notification = dm_id);
    UPDATE members SET cleared_through = dm_id WHERE id = 1;
    new_id := record_event(10,'mention',131,1131,81,114);
    ASSERT (SELECT array_agg(id) = ARRAY[new_id] FROM visible WHERE member = 1);
    ASSERT (SELECT count(*) = 2 FROM sendable WHERE notification = new_id);
    UPDATE members SET active = false WHERE id = 1;
    ASSERT (SELECT array_agg(token) = ARRAY[21] FROM sendable WHERE notification = new_id);
END $$;

-- Only followers opting in to new post alerts need notification work.
CREATE TABLE follows (
    author bigint, follower bigint, notify bool NOT NULL, PRIMARY KEY (author,follower)
);
INSERT INTO follows SELECT 42,n,n % 100 = 0 FROM generate_series(1,1000000) n;
CREATE INDEX follows_alerts ON follows (author,follower) WHERE notify;
ANALYZE follows;
SELECT pg_relation_size('follows_pkey') AS all_edges_bytes,
       pg_relation_size('follows_alerts') AS alert_index_bytes;
EXPLAIN (ANALYZE, TIMING OFF, BUFFERS OFF, COSTS OFF)
SELECT follower FROM follows WHERE author = 42 AND notify AND follower > 500000
ORDER BY follower LIMIT 500;
DO $$
BEGIN
    ASSERT (SELECT count(*) = 10000 FROM follows WHERE author = 42 AND notify);
END $$;
SQL
CONTAINER
