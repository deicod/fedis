#!/usr/bin/env bash
# Run from the repository root on x86-64 Linux. Only disposable VM disks.
set -euo pipefail
export LC_ALL=C
umask 077
cargo build --locked
work=$(mktemp -d)
container=
cleanup() {
    if [[ -n $container ]]; then docker rm -v "$container" >/dev/null; fi
    rm -rf "$work"
}
trap cleanup EXIT

# Use PostgreSQL's userspace with the host's Linux kernel. Keep host
# binaries and their loader separate from the image's libraries.
root=$work/root
mkdir "$root"
container=$(docker create --network none postgres:19)
docker export "$container" | tar -xf - -C "$root" --no-same-owner --same-permissions
mkdir "$root/tools"
cp tests/replacement/init "$root/init"
chmod 755 "$root/init" "$root" "$root/tools"
for binary in target/debug/fedis /usr/bin/ip /usr/bin/curl; do
    strip -o "$root/tools/${binary##*/}" "$binary"
    ldd "$binary" | awk '/=> \// {print $3} /^[[:space:]]*\// {print $1}' >"$work/libs"
    while read -r lib; do cp -L "$lib" "$root/tools/"; done <"$work/libs"
done
chmod -R a+rX "$root/tools"
(cd "$root" && find . -print0 | cpio --null -o -H newc --owner=0:0) >"$work/initrd"
cd "$work"
truncate -s 256M backup
truncate -s 1M history
boot() {
    local mode=$1
    shift
    timeout 90 qemu-system-x86_64 -accel kvm -cpu host -smp 2 -m 2048 -nic none \
        -display none -serial stdio -monitor none -no-reboot \
        -kernel "${KERNEL:-/boot/vmlinuz-linux}" -initrd initrd \
        -append "console=ttyS0 quiet panic=1 MODE=$mode EXPECTED=${expected:-}" \
        "$@" | while IFS= read -r line; do
            line=${line%$'\r'}
            case "$line" in
                Point|Loss|Ready) cut -d' ' -f1 /proc/uptime >"$line" ;;
            esac
            echo "$line"
        done | tee "$mode.log"
    grep -qx "PASS $mode" "$mode.log"
}

boot source -drive file=backup,format=raw,if=virtio -drive file=history,format=raw,if=virtio
expected=$(awk '/^Inventory / {print $2}' source.log)
[[ $expected =~ ^[0-9a-f]{64}$ ]]
disk=file=backup,format=raw,if=virtio,readonly=on
boot complete -drive "$disk" -drive file=history,format=raw,if=virtio,readonly=on
awk -v point="$(cat Point)" -v loss="$(cat Loss)" -v ready="$(cat Ready)" 'BEGIN {
    if (!point || loss <= point || ready <= loss) exit 1
    printf "Recovery gap %.2f seconds, replacement %.2f seconds\n", loss-point, ready-loss
}'
boot withheld -drive "$disk"
