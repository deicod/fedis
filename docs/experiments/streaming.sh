#!/usr/bin/env bash
# On x86-64 Linux, install the x86_64-unknown-linux-musl Rust target first.
# Example: bash docs/experiments/streaming.sh 200000 3
set -euo pipefail

count=${1:-10000}
runs=${2:-1}
if ! [[ $count =~ ^[1-9][0-9]{0,5}$ && $runs =~ ^[1-9][0-9]*$ ]] || ((count > 200000)); then
    echo "Expected 1 to 200000 clients and a positive run count" >&2
    exit 1
fi

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir "$work/src"
cp "$(dirname "$0")/streaming.rs" "$work/src/main.rs"
cat >"$work/Cargo.toml" <<'TOML'
[package]
name = "streaming-probe"
version = "0.0.0"
edition = "2024"
publish = false

[dependencies]
axum = { version = "=0.8.9", default-features = false, features = ["http1", "tokio", "ws"] }
futures-util = "=0.3.34"
sqlx = { version = "=0.9.1", default-features = false, features = ["runtime-tokio", "postgres"] }
tokio = { version = "=1.54.1", features = ["rt-multi-thread", "macros", "time"] }
tokio-tungstenite = "=0.29.0"
TOML
export CARGO_TARGET_DIR="$work/target"
cargo build --manifest-path "$work/Cargo.toml" --release --target x86_64-unknown-linux-musl -j 6
binary="$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/release/streaming-probe"

for ((run = 1; run <= runs; run++)); do
    echo "Run $run"
    docker run --rm -i --network none --user postgres --cpus 6 --memory 10g \
        --ulimit nofile=262144:262144 --tmpfs /tmp:size=512m,mode=1777 \
        -v "$binary:/probe:ro" postgres:19 bash -seu -- "$count" <<'CONTAINER'
export PGDATA=/tmp/data PGHOST=/tmp
initdb --no-locale --encoding=UTF8 --auth-local=trust --auth-host=trust >/dev/null
pg_ctl -o "-k /tmp -c listen_addresses=127.0.0.1" -l /tmp/server.log -w start
psql -Xq -v ON_ERROR_STOP=1 <<'SQL'
CREATE TABLE head (pos bigint NOT NULL);
INSERT INTO head VALUES (0);
CREATE TABLE batches (pos bigint PRIMARY KEY);
SQL
/probe node 0 &
left=$!
/probe node 1 &
right=$!
trap 'kill "$left" "$right" || true; pg_ctl -m fast -w stop' EXIT
until [[ -s /tmp/node0 && -s /tmp/node1 ]]; do
    kill -0 "$left" "$right"
    sleep 0.1
done
/probe load "$1"
if [[ -r /sys/fs/cgroup/memory.peak ]]; then
    echo "Container peak bytes including clients and database: $(cat /sys/fs/cgroup/memory.peak)"
fi
CONTAINER
done
