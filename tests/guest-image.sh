#!/usr/bin/env bash
# Build the isolated recovery guests. Arguments: work directory, init, extra tools.
set -euo pipefail
work=$1
container=
cleanup() {
    if [[ -n $container ]]; then docker rm -v "$container" >/dev/null; fi
}
trap cleanup EXIT

# Use PostgreSQL's userspace with the host's Linux kernel. Keep host
# binaries and their loader separate from the image's libraries.
root=$work/root
mkdir "$root"
container=$(docker create --network none postgres:19)
docker export "$container" | tar -xf - -C "$root" --no-same-owner --same-permissions
mkdir "$root/tools"
cp "$2" "$root/init"
chmod 755 "$root/init" "$root" "$root/tools"
for binary in target/debug/fedis /usr/bin/ip /usr/bin/curl "${@:3}"; do
    strip -o "$root/tools/${binary##*/}" "$binary"
    ldd "$binary" | awk '/=> \// {print $3} /^[[:space:]]*\// {print $1}' >"$work/libs"
    while read -r lib; do cp -L "$lib" "$root/tools/"; done <"$work/libs"
done
chmod -R a+rX "$root/tools"
(cd "$root" && find . -print0 | cpio --null -o -H newc --owner=0:0) >"$work/initrd"
