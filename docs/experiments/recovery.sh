#!/usr/bin/env bash
# Disposable PostgreSQL 19 drill with synthetic rows and one local file.
# All servers use Unix sockets in one network-isolated container.
set -euo pipefail

docker run --rm -i --network none --user postgres --cpus 2 --memory 2g \
    --tmpfs /tmp:size=1024m,mode=1777 postgres:19 bash -seu <<'CONTAINER'
set -o pipefail
export PGHOST=/tmp PGPORT=5432 PGDATABASE=postgres LC_ALL=C
cd /tmp || exit 1
mkdir -m 700 wal uploads saved_media recovered_media
stop_nodes() {
    for node in primary standby gap restored; do
        if test -f "$node/postmaster.pid"; then
            pg_ctl -D "$node" -m fast -w stop >/dev/null
        fi
    done
}
trap stop_nodes EXIT
start_node() {
    pg_ctl -D "$1" -l "/tmp/$1.log" -o "-p $PGPORT" -t 25 -w start >/dev/null ||
        { tail -n 25 "/tmp/$1.log"; exit 1; }
}
query() {
    psql -XqAt -v ON_ERROR_STOP=1 "$@"
}
initdb -D primary --no-locale --encoding=UTF8 --auth-local=trust --auth-host=reject >/dev/null
cat >>primary/postgresql.conf <<'CONF'
listen_addresses = ''
unix_socket_directories = '/tmp'
shared_buffers = '32MB'
archive_mode = on
archive_command = 'test ! -f /tmp/wal/%f && cp %p /tmp/wal/%f.tmp && mv /tmp/wal/%f.tmp /tmp/wal/%f'
plpgsql.check_asserts = on
CONF
start_node primary
query <<'SQL'
SHOW server_version;
CREATE TABLE grants (id int PRIMARY KEY, revoked bool DEFAULT false);
CREATE TABLE posts (id int PRIMARY KEY, body text, deleted bool DEFAULT false);
CREATE TABLE sends (post_id int PRIMARY KEY, state text);
INSERT INTO grants(id) VALUES (1),(2),(3);
INSERT INTO posts(id,body) VALUES (1,'first'),(2,'second');
INSERT INTO sends VALUES (1,'queued'),(2,'queued');
SQL

pg_basebackup -D base -X stream --checkpoint=fast
pg_verifybackup base
cp -a base standby
cat >>standby/postgresql.conf <<'CONF'
archive_mode = off
primary_conninfo = 'host=/tmp port=5432 user=postgres application_name=fedis_standby'
CONF
touch standby/standby.signal
PGPORT=5433 start_node standby
test "$(query -p 5433 -c 'SELECT pg_is_in_recovery()')" = t

# Force the following changes into WAL outside the completed base backup.
query -c 'SELECT pg_switch_wal()' >/dev/null
printf 'synthetic local upload\n' >uploads/file-3
cp uploads/file-3 saved_media/file-3
(cd uploads && sha256sum file-3) >media.manifest
query <<'SQL'
PREPARE old_writer(int,text) AS INSERT INTO posts(id,body) VALUES ($1,$2);
ALTER TABLE posts ADD COLUMN media_key text;
EXECUTE old_writer(3,'keep');
UPDATE posts SET media_key = 'file-3' WHERE id = 3;
BEGIN;
UPDATE grants SET revoked = true WHERE id = 1;
UPDATE posts SET deleted = true, body = NULL WHERE id = 1;
DELETE FROM sends WHERE post_id = 1;
COMMIT;
SELECT pg_create_restore_point('fedis_before_error');
-- The bad edit and two subsequent legitimate restrictions replicate together.
UPDATE posts SET body = 'bad edit' WHERE id = 3;
BEGIN;
UPDATE grants SET revoked = true WHERE id = 2;
UPDATE posts SET deleted = true, body = NULL WHERE id = 2;
DELETE FROM sends WHERE post_id = 2;
COMMIT;
SQL
last_commit=$(query -c 'SELECT pg_current_wal_flush_lsn()')
segment=$(query -c "SELECT pg_walfile_name('$last_commit')")
query -c 'SELECT pg_switch_wal()' >/dev/null
for ((attempt=0; attempt<200; attempt++)); do
    caught_up=$(query -p 5433 -c "SELECT pg_last_wal_replay_lsn() >= '$last_commit'")
    if test -s "wal/$segment" && test "$caught_up" = t; then break; fi
    sleep 0.1
done
test -s "wal/$segment" && test "$caught_up" = t || { echo 'Missing archive or replica lag'; exit 1; }

# Fence the old primary first. No clients or workers are connected.
pg_ctl -D primary -m fast -w stop >/dev/null
pg_ctl -D standby -t 25 -w promote >/dev/null
export PGPORT=5433
query <<'SQL'
DO $$
BEGIN
    ASSERT NOT pg_is_in_recovery();
    ASSERT (SELECT body = 'bad edit' FROM posts WHERE id = 3);
    ASSERT (SELECT count(*) = 2 FROM grants WHERE revoked);
    ASSERT (SELECT count(*) = 2 FROM posts WHERE deleted);
    ASSERT NOT EXISTS (SELECT FROM sends);
END $$;
-- This incident has a known, complete tail. Export only trusted denials.
COPY (SELECT id FROM posts WHERE deleted) TO '/tmp/removed';
SELECT 'standby promoted, including bad edit and both deletions';
SQL
pg_ctl -D standby -m fast -w stop >/dev/null

# Restore from a new copy. The backup and its archive stay untouched.
cp -a base restored
cat >>restored/postgresql.conf <<'CONF'
archive_mode = off
hot_standby = off
restore_command = 'cp /tmp/wal/%f %p'
recovery_target_timeline = 'current'
recovery_target_name = 'fedis_before_error'
recovery_target_action = 'promote'
CONF
touch restored/recovery.signal

# The very same verified base backup must fail to reach the named point
# if none of the later archived segments can be read.
cp -a restored gap
echo "restore_command = 'false'" >>gap/postgresql.conf
if pg_ctl -D gap -l /tmp/gap.log -o '-p 5435' -t 25 -w start >/dev/null 2>&1; then
    echo 'Unexpected success without the archive'
    exit 1
fi
grep -Fq 'recovery ended before configured recovery target was reached' gap.log ||
    { tail -n 25 gap.log; exit 1; }
echo 'negative control: PostgreSQL refused recovery without later WAL'

export PGPORT=5434
start_node restored
query <<'SQL'
DO $$
BEGIN
    ASSERT NOT pg_is_in_recovery();
    ASSERT (SELECT body = 'keep' AND media_key = 'file-3' FROM posts WHERE id = 3);
    ASSERT (SELECT revoked FROM grants WHERE id = 1);
    ASSERT (SELECT deleted FROM posts WHERE id = 1);
    ASSERT (SELECT NOT revoked FROM grants WHERE id = 2);
    ASSERT (SELECT NOT deleted FROM posts WHERE id = 2);
    ASSERT EXISTS (SELECT FROM sends WHERE post_id = 2);
END $$;
SELECT 'restore point reached, stale grant, post and job present';
SQL
test "$(query -c 'SELECT media_key FROM posts WHERE id = 3')" = file-3
printf 'wrong upload\n' >recovered_media/file-3
if (cd recovered_media && sha256sum -c ../media.manifest) >/dev/null 2>&1; then
    echo 'Unexpectedly accepted a mismatched media file'
    exit 1
fi
echo 'negative control: rejected mismatched media'
cp saved_media/file-3 recovered_media/file-3
(cd recovered_media && sha256sum -c ../media.manifest)

# Reconcile while isolated. An absent export or incomplete record must stop
# the drill. A production incident also needs an independent coverage check.
query <<'SQL'
BEGIN;
CREATE TEMP TABLE removed (id int PRIMARY KEY);
COPY removed FROM '/tmp/removed';
UPDATE grants SET revoked = true;
UPDATE posts SET deleted = true, body = NULL, media_key = NULL WHERE id IN (SELECT id FROM removed);
DELETE FROM sends WHERE post_id IN (SELECT id FROM removed);
DO $$
BEGIN
    ASSERT (SELECT count(*) = 2 FROM removed);
    ASSERT NOT EXISTS (SELECT FROM grants WHERE NOT revoked);
    ASSERT (SELECT array_agg(id) = ARRAY[3] FROM posts WHERE NOT deleted);
    ASSERT NOT EXISTS (SELECT FROM posts WHERE deleted AND body IS NOT NULL);
    ASSERT NOT EXISTS (SELECT FROM sends);
END $$;
COMMIT;
SELECT 'reconciled, all grants invalidated, only post 3 visible, no pending sends';
SQL
CONTAINER
