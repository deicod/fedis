#!/usr/bin/env bash
# M9-15. Only disposable Docker volumes and synthetic data.
set -euo pipefail

cleanup() {
    if [[ -n ${vault:-} ]]; then docker volume rm "$vault" >/dev/null; fi
    docker volume rm "$archive" >/dev/null
}
archive=$(docker volume create)
trap cleanup EXIT
vault=$(docker volume create)
host() {
    docker run --rm -i --network none --cpus 2 --memory 1g \
        --tmpfs /tmp:size=512m,mode=1777 -e PGDATA=/tmp/data -e PGHOST=/tmp \
        -e PGDATABASE=postgres -e LC_ALL=C -w /tmp \
        -v "$archive:/archive:$1" -v "$vault:/vault:$1" --entrypoint bash postgres:19 \
        -ec 'if [[ $1 == rw ]]; then
                 chown postgres /archive /vault
                 chmod 700 /archive /vault
             fi
             exec gosu postgres bash -seuo pipefail -- "$2"' -- "$1" "$2"
}

host rw capture <<'SOURCE'
umask 077
query() { psql -XqAt -v ON_ERROR_STOP=1 "$@"; }
mkdir /archive/wal /archive/media live
initdb --no-locale --encoding=UTF8 --auth-local=peer --auth-host=reject >/dev/null
cat >>data/postgresql.conf <<'CONF'
listen_addresses = ''
unix_socket_directories = '/tmp'
shared_buffers = '32MB'
archive_mode = on
archive_timeout = '60s'
archive_command = 'bash /tmp/store %p %f'
CONF
cat >store <<'STORE'
#!/bin/bash
set -eu
cd /archive/wal
if [[ -f $2 ]]; then
    cmp "/tmp/data/$1" "$2"
else
    cp "/tmp/data/$1" "$2.tmp"
    sync "$2.tmp"
    ln "$2.tmp" "$2"
    rm "$2.tmp"
fi
sync .
STORE
pg_ctl -l server.log -w start >/dev/null
query <<'SQL'
CREATE ROLE fedis_runtime;
CREATE TABLE inventory(kind text, name text PRIMARY KEY, bytes int, digest text);
CREATE TABLE instance(domain text);
INSERT INTO instance VALUES ('backup.test');
SQL
# Require explicit denials for both server file access directions.
for action in "SELECT pg_read_file('/archive/base/PG_VERSION')" \
              "COPY (SELECT 1) TO '/archive/write'"; do
    if query -c "SET ROLE fedis_runtime" -c "$action" 2>error; then exit 1; fi
    grep -Eq 'permission denied|must be superuser' error || { cat error; exit 1; }
done
pg_basebackup -D /archive/base -X stream --checkpoint=fast --manifest-checksums=SHA256
pg_verifybackup /archive/base
query -c 'SELECT pg_switch_wal()' >/dev/null

# Reference the original bytes in PostgreSQL, independently of saved copies.
record() {
    local digest length
    digest=$(sha256sum "live/$2")
    length=$(stat -c %s "live/$2")
    query -c "INSERT INTO inventory VALUES ('$1','$2',$length,'${digest%% *}')"
}
printf 'domain=backup.test\n' >live/config
record config config
cp live/config /archive/
openssl rand -hex 32 >/vault/pass
for version in signing-v1 signing-v2; do
    openssl rand 32 >"live/$version"
    record key "$version"
    openssl enc -aes-256-cbc -pbkdf2 -iter 200000 -salt -pass file:/vault/pass \
        -in "live/$version" -out "/archive/$version.enc"
done
query -c 'SELECT pg_switch_wal()' >/dev/null
for object in original thumbnail evidence; do
    printf 'synthetic %s\n' "$object" >"live/$object"
    record media "$object"
    cp "live/$object" /archive/media/
done
query -c 'SELECT * FROM inventory ORDER BY name' >/archive/manifest
point=$(query -c "SELECT pg_create_restore_point('common')")
last=$(query -c "SELECT pg_walfile_name('$point')")
query -c 'SELECT pg_switch_wal()' >/dev/null
for attempt in {1..200}; do
    if [[ -s /archive/wal/$last ]]; then break; fi
    sleep 0.1
done
test -s "/archive/wal/$last"
query -c "SELECT system_identifier, current_setting('server_version_num'), timeline_id
          FROM pg_control_system(), pg_control_checkpoint()" >/archive/identity
head -1 /archive/base/backup_label >/archive/start
echo "$point $last" >/archive/target
pg_ctl -m fast -w stop >/dev/null
sync -f /archive /vault
SOURCE

# No live volumes survive. Each verifier gets a new cluster directory and
# a private working copy so that failures cannot change the recovery set.
restore() {
    host ro "$1" <<'RESTORE'
umask 077
query() { psql -XqAt -v ON_ERROR_STOP=1 "$@"; }
cp -a /archive/* .
read -r point last <target
case "$1" in
    wal) rm "wal/$last" ;;
    key) rm signing-v1.enc ;;
    media) rm media/evidence ;;
esac
pg_verifybackup base
mv base data
cat >>data/postgresql.conf <<'CONF'
archive_mode = off
hot_standby = off
restore_command = 'cp /tmp/wal/%f %p'
recovery_target_timeline = 'current'
recovery_target_name = 'common'
recovery_target_action = 'promote'
CONF
touch data/recovery.signal
if ! pg_ctl -l server.log -t 25 -w start >/dev/null 2>&1; then
    if grep -Fq 'recovery ended before configured recovery target was reached' server.log; then
        exit 41
    fi
    tail -25 server.log
    exit 1
fi
trap 'pg_ctl -m fast -w stop >/dev/null' EXIT
test "$(query -c 'SELECT pg_is_in_recovery()')" = f
test "$(query -c 'SELECT pg_last_wal_replay_lsn()')" = "$point"
query -c "SELECT system_identifier, current_setting('server_version_num'), prev_timeline_id
          FROM pg_control_system(), pg_control_checkpoint()" | cmp - identity
query -c 'SELECT * FROM inventory ORDER BY name' | cmp - manifest
test "$(cat config)" = "domain=$(query -c 'SELECT domain FROM instance')"
while IFS='|' read -r kind name bytes digest; do
    case "$kind" in
        key)
            [[ -f $name.enc ]] || exit 42
            openssl enc -d -aes-256-cbc -pbkdf2 -iter 200000 -pass file:/vault/pass \
                -in "$name.enc" -out "$name"
            ;;
        media)
            name="media/$name"
            [[ -f $name ]] || exit 43
            ;;
        config) ;;
        *) exit 1 ;;
    esac
    test "$(stat -c %s "$name")" = "$bytes"
    echo "$digest  $name" | sha256sum --check --status
done <manifest
echo 'Verified common point (system ID | version | source timeline, start, target LSN and segment)'
cat identity start target
cut -d'|' -f1-3 manifest
RESTORE
}

for control in wal:41 key:42 media:43; do
    status=0
    restore "${control%:*}" || status=$?
    test "$status" = "${control#*:}" || { echo "Unexpected $control status $status"; exit 1; }
    echo "Missing ${control%:*} rejected"
done
restore complete
