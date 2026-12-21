# Rust stack

## Decision

Use Tokio, Axum and SQLx across the [modular monolith](architecture.md).
Axum and SQLx can share the Tokio runtime. Write PostgreSQL queries directly
in SQL so that transaction boundaries and database operations stay explicit.

| Library | Responsibility | Rough Go equivalent |
| --- | --- | --- |
| [Tokio](https://docs.rs/tokio/latest/tokio/task/) | Schedule asynchronous tasks and handle timers and network I/O | Go's scheduler, goroutines and timers |
| [Axum](https://docs.rs/axum/latest/axum/) | Route requests and extract typed parameters and JSON payloads | `net/http` with a router and request decoding |
| [SQLx](https://docs.rs/sqlx/latest/sqlx/) | Run explicit PostgreSQL queries and manage transactions and connections | `pgxpool` with optional static query checks |

## Example workflow for publishing a post

1. An Axum handler decodes the request and calls the publishing function.
   The same visibility rules apply to every caller.
2. The function saves the post and a record of pending delivery work in one
   [transaction](https://docs.rs/sqlx/latest/sqlx/struct.Transaction.html).
   The handler can report success once the commit completes.
3. A worker picks up committed work. It releases its database connection
   before contacting a remote server. Limit concurrent deliveries per
   destination and across all workers to keep memory and socket use bounded.

Calling a Rust `async fn` creates a [future](https://tokio.rs/tokio/tutorial/hello-tokio).
Use `.await` to wait for an operation in the current task. Use `tokio::spawn`
when work needs its own task. A task lives in one process, so a restart must
be able to recover pending deliveries from storage.

## Operational trade-offs

- Share a [connection pool](https://docs.rs/sqlx/latest/sqlx/struct.Pool.html)
  within a process. Budget connections across all replicas and reserve capacity
  for maintenance.
- SQLx's [`query!` macro](https://docs.rs/sqlx/latest/sqlx/macro.query.html)
  can check static SQL at build time. It needs access to a database with the
  right schema or up-to-date metadata prepared with `cargo sqlx prepare`.

## Feasibility check

An isolated test used Tokio 1.54.1, Axum 0.8.9, SQLx 0.9.1 and PostgreSQL 19.0.
These versions describe the test environment. The Rust library versions
remain open, and [PostgreSQL 19](architecture.md#database) is the minimum.

An in-process HTTP request persisted one post and one pending delivery.
A second request deliberately violated a database constraint on the delivery.
Both row counts stayed at one, confirming rollback of the second post.

The test covered the HTTP handler and database transaction. Throughput,
resource use and delivery to a real Mastodon peer still need separate tests.
