# Fedis planning

Fedis will be a new Fediverse backend written in **Rust**. We aim for full
compatibility with Mastodon 5 and later for clients and federating servers,
subject to our [security requirements](#design-principles). The
[compatibility matrix](compatibility.md#first-compatibility-matrix) records
tested behavior and remaining gaps.

The [development roadmap](roadmap.md) proposes fourteen milestones. The
[first runnable instance](roadmap.md#first-runnable-instance) starts on
loopback, checks PostgreSQL and serves basic instance information.
Use the [task index](tasks/README.md) to start a fresh session with one
assignment. The first is [M1-01](tasks/m1.md#m1-01), a buildable Rust package.

The [architecture](architecture.md) uses a modular monolith with
[PostgreSQL 19 or later](architecture.md#database) as its only required external
service.

The [Rust stack](rust-stack.md) consists of **Tokio** for asynchronous work,
**Axum** for HTTP and **SQLx** for direct PostgreSQL access.

The [project structure](project-structure.md) groups code by feature in one
Cargo package with a library and a single binary.

The [ID strategy](identifiers.md) uses local 64-bit keys, decimal strings
for Mastodon account and status IDs, and full URIs for ActivityPub identities.

The [account model](accounts.md) supports personal and shared profiles.
A membership gives one user a role on one account. Owners can customize
[individual permissions](accounts.md#individual-permissions) for that membership.

The [authentication proposal](authentication.md) covers sign-in, recovery
and Mastodon OAuth. Public clients must use [PKCE with S256](authentication.md#pkce-requirement).
A [PostgreSQL experiment](experiments/authorization.sh) checks concurrent
code exchange and membership changes.

The [post model proposal](posts.md) covers local and federated posts,
audiences, edits, replies, quotes, boosts, favourites, media and polls.

The [media architecture](media.md) covers private storage, upload processing,
access to protected files and a bounded remote cache. A
[PostgreSQL experiment](experiments/media.sh) checks concurrent requests
and cleanup.

The [search architecture](search.md) covers accounts, hashtags, public posts
and personal libraries. A [PostgreSQL experiment](experiments/search.sh)
compares query plans and checks access after permissions change.

The [moderation architecture](moderation.md) covers reports, staff permissions,
restrictions, appeals and spam controls. A [PostgreSQL experiment](experiments/moderation.sh)
checks concurrent decisions, report forwarding, audit writes and domain rules.

The [notification architecture](notifications.md) covers filtering, grouping,
team inboxes and [push privacy](notifications.md#push-privacy-and-client-compatibility).
A [PostgreSQL experiment](experiments/notifications.sh) checks retries,
member visibility and device subscriptions.

The [home timeline](timelines.md) combines prepared entries for active local
accounts with posts fetched on demand. A [PostgreSQL experiment](experiments/timelines.sql)
compares the read and write costs.

The [background job queue](jobs.md) uses PostgreSQL to coordinate workers,
recover interrupted jobs and limit concurrent deliveries to each remote server.

The [federation architecture](federation.md) covers ActivityPub discovery,
signed requests, actor permissions and delivery. A [PostgreSQL experiment](experiments/federation.sh)
checks duplicates, out-of-order deletions and shared inboxes.

The [streaming architecture](streaming.md) covers WebSockets, server-sent events
and live updates across processes. A [load test](experiments/streaming.sh)
exercises the WebSocket transport with a shared public feed.

The [web client](web-client.md) is a Svelte app that the Fedis binary serves
itself. Members read and take part in it. Its [design](web-design.md) makes the
audience of every post visible. The [staff workspace](staff-workspace.md) brings
moderation and administration into the same client and follows the Mastodon
v5.0.4 admin API.

The [backup and recovery decision](operations.md) covers backups, failover
and reopening after data loss. A [recovery drill](experiments/recovery.sh)
exercises standby promotion and point-in-time recovery on PostgreSQL 19.

## Design principles

- **Security takes priority over compatibility.** If matching Mastodon would
  weaken a security control, keep the control. Document the affected workflow,
  the reason for the difference and the expected behavior in Fedis.
- **Keep it simple (KISS).** Give each module one clear responsibility. Add
  abstractions or required services only when a concrete use case justifies them.
- **Keep protocol details at the edges.** Translate Mastodon API requests and
  ActivityPub messages into shared domain operations. Fedis owns its data model,
  storage layout and execution strategy.
- **Bound resource use.** Limit concurrency, queue growth and memory use. A slow
  remote server should never consume all available delivery capacity.
- **Measure the whole deployment.** Include required services when measuring
  idle memory, CPU time, disk I/O and peak memory under load. Compare the same
  workload on the same hardware, including request latency and delivery delays.

## Deployment and scale

One Rust binary can run all roles together or distribute them across processes
and hosts.
Both deployment sizes share the same domain rules and observable behavior.

- **Small instances** should run on one host with low idle resource use and few
  required services.
- **Large instances** should be able to add capacity where load grows. For
  example, operators should be able to increase federation delivery throughput
  independently of HTTP request handling.

Test both profiles with a burst of posts addressed to followers across many
remote servers. Keep some destinations slow. Measure timeline read latency,
delivery delay to healthy servers, peak memory and time to drain the backlog.
Record concurrent clients, posts per second and distinct destinations per post
so the results can be reproduced.

## How we check compatibility

The [compatibility matrix](compatibility.md) starts with eight
cases observed on Mastodon v5.0.4. The [reference test](experiments/mastodon.sh)
exercises a running instance with synthetic accounts.
See the [release readiness report](readiness.md) for measured results and remaining gaps.

| Surface | What to verify |
| --- | --- |
| Client APIs | OAuth, REST and streaming behavior, including permissions, errors, pagination and events |
| Federation | WebFinger discovery and ActivityPub interactions in both directions, including visibility, updates and deletions |

Run the same scenarios against Fedis and a pinned Mastodon release. Record
the release, the observed behavior and any gaps. Recheck affected scenarios
when Mastodon changes. Advertise only capabilities that Fedis has verified.
Track intentional security differences separately from missing features.
For example, [a public app that omits PKCE](authentication.md#pkce-requirement)
must receive an error even if the reference server accepts the request.

A post with [`private` visibility](https://docs.joinmastodon.org/entities/Status/#visibility)
and no mentions should reach a follower on another server. An unrelated account
on that same server must be unable to read it. Fedis should define the audience
once and use that rule for API reads, streaming and [federation](https://docs.joinmastodon.org/spec/activitypub/).

## Reference release

The first reference is [Mastodon v5.0.4](https://github.com/mastodon/mastodon/releases/tag/v5.0.4).
It reports [`api_versions.mastodon = 12`](https://github.com/mastodon/mastodon/blob/v5.0.4/lib/mastodon/version.rb#L46-L50).
Mastodon tracks this [API version](https://docs.joinmastodon.org/entities/Instance/#api_versionsmastodon)
independently of its release number.

To inspect the source locally, run this optional command from the Fedis repository
root. Git ignores the checkout.

```sh
git clone --depth 1 --branch v5.0.4 https://github.com/mastodon/mastodon.git .reference/mastodon
```

## Open questions

- Which queue sizes, retry limits and per-origin concurrency can we sustain?
- How long should we keep [activity receipts and deletion markers](federation.md#who-can-change-what)?
- What workloads, hardware budgets and latency targets should we use for each profile?
- Which released mobile clients should we include in the [compatibility matrix](compatibility.md#next-scenarios)?
