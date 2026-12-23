# Architecture

## Decision

Build Fedis as a **modular monolith** with one Rust binary. Operators can run
all roles in one process or start more instances of the same binary for the
roles that need capacity. All roles ship together.

All roles share the same [Rust stack](rust-stack.md). Tokio runs asynchronous
tasks, Axum handles incoming HTTP requests and SQLx executes PostgreSQL queries.

[Feature modules](project-structure.md) own their business rules and SQL.
Roles select which work a process runs. For example, the API and federation
roles both use the same rules to decide who may read a post.
The [federation module](federation.md) authenticates remote actors before
applying those rules.

## Database

Fedis requires [PostgreSQL 19](https://www.postgresql.org/docs/19/) or later.
It is the only external service required for the initial architecture. Both
deployment sizes can operate without Redis, Elasticsearch or a message broker.

PostgreSQL allocates [local IDs](identifiers.md) for all application
processes. Accounts and statuses use time-based keys for ordering.

The [background job queue](jobs.md) uses short transactions and expiring
leases to let another worker resume interrupted work.

Each [streaming process](streaming.md) reads a short log of committed changes.
PostgreSQL `LISTEN` and `NOTIFY` wake readers across processes. A periodic
check covers missed signals.

The [search module](search.md) uses a partial PostgreSQL
[GIN index](https://www.postgresql.org/docs/19/textsearch-indexes.html) for
public posts and existing account relationships for personal searches.

## Deployment

On a small host, one process handles requests, streams events and runs
background jobs. Modules call each other directly within the process.

On a large instance, operators can scale each role independently. A burst of
outbound deliveries may require more federation workers while the number of
API processes stays the same.

The following split is illustrative. Role names and CLI syntax remain open.

| Role | Work |
| --- | --- |
| API | Handle client requests without tying a session to a particular process and serve the planned [web client](web-client.md#delivery) |
| Streaming | Maintain live client connections and send events |
| Federation | Exchange activities with other servers and retry failed deliveries |
| Worker | Run other background jobs such as media processing |

The [operations guide](operations.md) describes recovery of the writable
primary in either deployment and proposes a release procedure.

## What must hold in both deployments

Consider a client publishing a post while a remote server is offline.

1. Before reporting success, persist the post and enough information to resume
   delivery after a restart. The client can finish without waiting for the peer.
2. Bound concurrent deliveries per destination so a slow server leaves capacity
   for other destinations.
3. Make retries safe. If a worker stops after sending an activity but before
   recording success, retry with the same activity identity.

Test this scenario in both layouts. Check that healthy peers receive the post
while one peer is offline. When that peer returns, interrupt the delivering
process after the peer accepts the activity but before Fedis records success.
Restart the process and verify that the peer still shows exactly one post
after the retry.

The [queue experiment](jobs.md#postgresql-19-experiment) covers job claims
and recovery. The [WebSocket experiment](streaming.md#websocket-experiment)
covers two processes receiving the same committed change.
