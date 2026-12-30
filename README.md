# Fedis

Fedis is a project to build a lightweight Fediverse server backend from
scratch in Rust. We aim for full compatibility with Mastodon 5 and later.
Where compatibility conflicts with security, security takes priority.
It serves its own [web client](docs/web-client.md) from [`web/`](#web-client).

[Project plan](docs/README.md) · [Roadmap](docs/roadmap.md) · [One task per session](docs/tasks/README.md)

## Build locally

Use stable Rust with Cargo (2024 edition, tested with Rust 1.100.1).
Install OpenSSL development headers and libraries (on Linux also install
`pkg-config`). Run these commands from the repository root.

```sh
cargo build --locked
./target/debug/fedis --version
cargo test --locked
```

`fedis --help` and `fedis --version` work without configuration or services.
After [provisioning the roles and schema](docs/operations.md#releases-and-shutdown),
run `./target/debug/fedis migrate` as `fedis_migrator` on a writable
PostgreSQL 19+ primary. Repeating the command with the same domain is safe.
A different domain fails before pending migrations run. Leave `PGHOSTADDR`
unset so the URL selects the server. Use a trusted local connection as
this build has no PostgreSQL TLS support.
Run `fedis serve` as `fedis_runtime` with the same domain on 127.0.0.1:8080.

- Set `FEDIS_DOMAIN` to a lowercase ASCII DNS hostname such as
  `social.example`. Omit the scheme, port, path and trailing dot.
  IP addresses are unsupported.
- Supply `DATABASE_URL` separately for each role through the environment.
  Use `postgresql://user:password@host:5432/database` or the `postgres://`
  scheme. The port is optional. Percent-encode reserved characters in
  credentials. The initial parser accepts a single TCP host and database
  without query parameters or fragments.
- Fedis strips [tracking parameters](docs/posts.md#tracking-parameters)
  from links in posts by default. To keep them, set
  `FEDIS_STRIP_TRACKING_PARAMS=false` in the runtime environment and
  restart `fedis serve`.

For a new instance with signup disabled, [configure SMTP and create the
first administrator](docs/administration.md) with a separate operator login.
The guide covers Docker Compose, browser passkey enrollment, user management
and recovery if the last administrator loses access. You can then
[open public signup](docs/administration.md#public-signup) with email
confirmation and a passkey.

## Web client

The server builds and runs without Node. For work on the client in `web/`
use Node 24 or 26 (tested with 24.23.0 and 26.15.1) and run these commands
from the repository root.

```sh
npm --prefix web ci
npm --prefix web run check
npm --prefix web test
npm --prefix web run build
```

`check` covers types, Svelte diagnostics, lint rules and formatting. `build`
writes to `web/dist` and fails above the [size budget](docs/web-client.md#budgets).
`npm --prefix web run dev` starts Vite with live reload. To work with a
running Fedis and synthetic people, use the
[development mode](docs/web-client.md#checks) of `tests/web.py` instead.

The next `cargo build` embeds `web/dist` in the binary, and `serve` offers the
client at [its addresses](docs/web-client.md#addresses). With `FEDIS_WEB_CLIENT=0`
or without `web/dist` they return 404.

## Tagged releases

The [release workflow](.github/workflows/release.yml) runs only when a new
`vMAJOR.MINOR.PATCH` tag is pushed. Pull requests and merges to `main` do
not build images. To cut a release, update the version in `Cargo.toml` and
`Cargo.lock` through a PR, then tag the reviewed commit. For example, for
version `0.1.0` on an up-to-date `main`, run the following commands.

```sh
git tag -a v0.1.0 -m "Fedis v0.1.0"
git push origin refs/tags/v0.1.0
```

The workflow checks the tag against `fedis --version` and runs the container
test with PostgreSQL 19 before publishing. It pushes the exact version tag
to `ghcr.io/deicod/fedis` and creates a [GitHub release](https://github.com/deicod/fedis/releases)
with generated notes, the tested Linux AMD64 binary and a SHA-256 checksum.
Only the release marked latest by GitHub updates the `latest` image tag.
Use a fresh tag for each version.

The binary is built on Debian 13 (trixie) and dynamically links libcurl
and OpenSSL. Install `libcurl4t64`, `libssl3t64` and `ca-certificates` on
that system. Download both files for the same version, then verify and
unpack them in the same directory.

```sh
sha256sum -c fedis-v0.1.0-linux-amd64.tar.gz.sha256
tar -xzf fedis-v0.1.0-linux-amd64.tar.gz
./fedis --version
```

## Container image

The Linux AMD64 image includes the migrations and the [web client](#web-client)
and runs as UID and GID 65532. The build needs no Node on the host.

Build and test locally with Docker on Linux AMD64. The test starts its
own disposable PostgreSQL 19 database.

```sh
docker build -t fedis:local .
tests/container.sh fedis:local
```

For deployment, [provision the database](docs/operations.md#releases-and-shutdown)
on a trusted Docker network called `fedis`. Prepare two private environment
files outside the checkout. Each contains the same `FEDIS_DOMAIN` and a
`DATABASE_URL` using the database's network hostname and the corresponding
login (`fedis_migrator` or `fedis_runtime`).

```sh
image=ghcr.io/deicod/fedis:latest
docker pull "$image"
docker run --rm --network fedis --env-file /etc/fedis/migrator.env "$image" migrate
docker run --rm --network fedis --env-file /etc/fedis/runtime.env \
  -p 127.0.0.1:8080:8080 "$image"
```

The default command is `serve`. Append `worker` and omit the port mapping
to run only background jobs. The image sets `FEDIS_LISTEN_ADDR=0.0.0.0:8080`
inside the container. Other containers on the same network can reach it.
Keep plain HTTP behind a TLS proxy and avoid host networking.

The image serves the [web client](#web-client) on the instance's own domain. Let the
proxy forward every path to Fedis, including `/`. Other software on that domain, such
as a redirect from `/`, would hide the client. Set `FEDIS_WEB_CLIENT=0` in `runtime.env`
to go without it.

For a separately hosted Elk client, set `FEDIS_ELK_ORIGIN=https://elk.example.org`
on `serve` and forward `OPTIONS` and `Origin` through the proxy. The
[client CORS policy](docs/authentication.md#browser-client-cors) is off by default.

## Rehearse local startup

Use Linux with a local Docker daemon, the `postgres:19` image and free
loopback port 8080. After the locked build above, run the complete
rehearsal with disposable data and no existing database or credentials.

```sh
cargo test --locked --test serve local_startup_and_restart -- --ignored --exact
```

To see the responses yourself, run this Bash block from the repository root
with OpenSSL and curl installed. Use a trusted development host with shell
tracing off. The database has no TLS. The block creates a fresh cluster in
memory, publishes a random loopback port and removes the container on exit.
Only the two temporary Fedis logins can connect over TCP.

```bash
(
  set -eu
  unset PGHOSTADDR
  export FEDIS_DOMAIN=one.test
  db=$(docker run --rm -d --user=postgres --tmpfs=/tmp:mode=1777,size=512m \
    -e PGDATA=/tmp/primary -e PGHOST=/tmp -p 127.0.0.1::5432 postgres:19 sleep 300)
  pid=
  cleanup() {
    if [[ -n $pid ]]; then kill -TERM "$pid" 2>/dev/null || true; fi
    docker rm -f "$db" >/dev/null
  }
  trap cleanup EXIT
  docker exec "$db" bash -ec '
    initdb --no-locale --encoding=UTF8 --auth-local=trust --auth-host=reject
    echo "host postgres fedis_migrator,fedis_runtime all scram-sha-256" >> "$PGDATA/pg_hba.conf"
    pg_ctl -o "-k /tmp -h 0.0.0.0" -l /tmp/server.log -w start
  '
  address=$(docker port "$db" 5432)
  migration_password=$(openssl rand -hex 24)
  runtime_password=$(openssl rand -hex 24)
  docker exec -i "$db" psql -X -v ON_ERROR_STOP=1 postgres <<SQL
CREATE ROLE fedis_migrator LOGIN PASSWORD '$migration_password';
CREATE ROLE fedis_runtime LOGIN PASSWORD '$runtime_password';
CREATE ROLE fedis_operator NOLOGIN;
CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;
SQL
  DATABASE_URL="postgres://fedis_migrator:$migration_password@$address/postgres" \
    ./target/debug/fedis migrate
  unset migration_password
  for run in first restart; do
    DATABASE_URL="postgres://fedis_runtime:$runtime_password@$address/postgres" \
      ./target/debug/fedis serve &
    pid=$!
    for path in health ready api/v2/instance; do
      printf '%s /%s ' "$run" "$path"
      curl --noproxy '*' -fs --retry-connrefused --retry 4 --retry-delay 1 \
        --max-time 2 -w ' HTTP %{http_code}\n' "http://127.0.0.1:8080/$path"
    done
    kill -TERM "$pid"
    wait "$pid"
    pid=
  done
)
```

Expect six HTTP 200 responses. Health returns `OK` and discovery reports
`one.test` as both domain and title with registration disabled on both
runs. Only the server restarts. The second start uses the original database
without another migration.

## Full local checks

Also have `postgres:18` available for the old-server rejection test.
The Docker fixtures use private Unix sockets for administration and
temporary loopback ports for binary tests. Run one suite at a time.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked -- --include-ignored
python3 docs/tasks/brief.py --check
```

For changes under `web/` also run the [client's commands](#web-client).

## License

Fedis is licensed under the GNU Affero General Public License, version 3
or any later version (AGPL-3.0-or-later). See [LICENSE](LICENSE) for the
full license text.

Copyright (C) 2026 Darko Luketic <info@icod.de>.
