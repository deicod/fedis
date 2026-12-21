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

The binary currently supports only `--version`. It prints the package version
from `Cargo.toml` and needs no configuration or running services.
