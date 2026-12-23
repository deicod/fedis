# Project structure

## Decision

Use one [Cargo package](https://doc.rust-lang.org/book/ch07-01-packages-and-crates.html)
with one library and one deployable binary. The library holds the server logic
and exposes the same entry points to the binary and integration tests.

Organize modules by feature. Each feature owns its business rules and SQL.
Pass dependencies directly and keep helpers with the features that use them.
Introduce shared abstractions only when a concrete need arises.

Keep the planned [web client](web-client.md#stack-and-layout) in `web/` as
a package of its own. The Rust build embeds its output and works without it.

## Layout

The tree shows the planned layout for publishing and federation. Start with
the [first milestone](roadmap.md#build-in-three-steps) and create files as
each feature is implemented.

```text
fedis/
├── Cargo.toml
├── Cargo.lock
├── docs/
├── migrations/
├── src/
│   ├── main.rs          Process startup, configuration and shutdown
│   ├── lib.rs           Assemble the router and start the selected roles
│   ├── mastodon.rs      Client requests, response formats and HTTP errors
│   ├── posts.rs         Publishing, visibility and transaction boundaries
│   ├── posts/
│   │   └── store.rs     Private SQL for posts
│   ├── delivery.rs      Pending work, claims and retry state
│   └── federation.rs    ActivityPub messages and communication with peers
├── tests/
│   └── publish.rs       Exercise the router against PostgreSQL
└── web/                 Svelte client, embedded in the binary when built
```

In Rust, `posts.rs` declares its [child module](https://doc.rust-lang.org/book/ch07-05-separating-modules-into-different-files.html)
with `mod store;`. This lets us start with one file per feature and move code
into smaller files as the feature grows. Accounts and timelines can follow
the same pattern.

## Publishing a post

1. **Client API.** `mastodon` converts the authenticated request into arguments
   for `posts::publish`. Axum types and Mastodon field names stay in the handler.
2. **Business rules.** `posts` checks the author's permissions and determines
   the audience. The client API and federation use the same visibility rules.
3. **Storage.** `posts::publish` opens one SQLx transaction. It passes the same
   connection to `posts::store::insert` and `delivery::record`. Both writes
   must commit before the handler returns success.
4. **Delivery.** A federation worker claims committed work through `delivery`,
   releases the database connection, sends the activity and records the outcome.
   The publishing request never waits for a remote server.

The worker can run alongside the HTTP handler or in a separate process.
The [deployment roles](architecture.md#deployment) use the same modules in
either case. The [job queue](jobs.md) describes how to claim work and
recover from a worker failure.

## What Rust enforces

Keep `posts::store` private and give `insert` [`pub(super)` visibility](https://doc.rust-lang.org/reference/visibility-and-privacy.html).
The parent module can use it. A sibling such as `mastodon` cannot import it.
Expose `posts::publish` with `pub(crate)` so other modules in the library can
call it. The binary and [integration tests](https://doc.rust-lang.org/book/ch11-03-test-organization.html)
use the library's public entry points.

Rust enforces access to private items. Keeping protocol types out of business
rules is a design convention. Consider a separate crate if a dependency
boundary needs compiler enforcement or another program needs the same code.

## Checks

- Unit-test visibility rules next to the code in `posts` without a database.
- In `tests/publish.rs`, force the second write to fail and check that neither
  the new post nor its delivery record survives.
- Run the [delivery recovery scenario](architecture.md#what-must-hold-in-both-deployments)
  with all roles together and with a separate federation worker.
