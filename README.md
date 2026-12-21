# Fedis

Fedis is a project to build a lightweight Fediverse server backend from
scratch in Rust. We aim for full compatibility with Mastodon 5 and later.
Where compatibility conflicts with security, security takes priority.

[Project plan](docs/README.md) · [Roadmap](docs/roadmap.md) · [One task per session](docs/tasks/README.md)

## Build locally

Use stable Rust with Cargo (2024 edition, tested with Rust 1.100.1).
Run these commands from the repository root.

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
`fedis serve` still exits after validating configuration.

- Set `FEDIS_DOMAIN` to a lowercase ASCII DNS hostname such as
  `social.example`. Omit the scheme, port, path and trailing dot.
  IP addresses are unsupported.
- Supply `DATABASE_URL` separately for each role through the environment.
  Use `postgresql://user:password@host:5432/database` or the `postgres://`
  scheme. The port is optional. Percent-encode reserved characters in
  credentials. The initial parser accepts a single TCP host and database
  without query parameters or fragments.

## PostgreSQL preflight and migration tests

On Linux with a local Docker daemon, run the database tests explicitly.

```sh
cargo test --locked --test preflight -- --include-ignored
cargo test --locked --lib migration -- --ignored
```

The fixture starts disposable `postgres:18` and `postgres:19` containers
without networking. It uses private Unix sockets and in-memory data
directories. No operator database or `DATABASE_URL` is needed. The default
test suite covers unavailable and stalled sockets without Docker on Unix.
