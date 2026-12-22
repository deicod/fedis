#!/usr/bin/env bash
# Run from the repository root on x86-64 Linux. Only disposable VM disks.
set -euo pipefail
export LC_ALL=C
umask 077
cargo build --locked
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
bash tests/guest-image.sh "$work" tests/replacement/init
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
