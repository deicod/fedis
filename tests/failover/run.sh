#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C
umask 077
cargo build --locked
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
bash tests/guest-image.sh "$work" tests/failover/init /usr/bin/insmod
cp tests/release/base.sql "$work/"
modprobe --show-depends virtio_net >"$work/modules"
cd "$work"
chmod 644 base.sql
# Append the network driver and dependencies in load order.
i=0
while read -r action path _; do
    [[ $action == insmod ]] || continue
    ((++i))
    zstd -dcf "$path" >"net-$i.ko"
done <modules
printf '%s\n' base.sql net-*.ko | cpio -o -H newc --owner=0:0 >>initrd
head -c 4096 /dev/urandom >media
sync media
for node in primary standby spare; do
    truncate -s 768M "$node"
    mkfs.ext4 -q "$node"
done
python3 "$OLDPWD/tests/failover/run.py"
