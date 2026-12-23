# Development roadmap

**Proposal.** Start with a local instance that survives a restart. Add
client authorization, then a private post and its audience. Keep that
post as the running example when delivery crosses a server boundary.
Each milestone ends with a reproducible test on a running build.

## One task per session

Use the [task index](tasks/README.md) for implementation. Each task has
a stable ID, linked inputs, prerequisites, a bounded change and acceptance
checks. Start a fresh session for each ID. Plan well below 200,000 tokens
including tools, testing, review and handoff. Each task goes through
[one PR and a clean Codex review](tasks/README.md#pull-request-and-codex-review).
The checkboxes on `main` record merged progress. The checks below cover
the assembled milestone.

## Milestones

The case numbers refer to the [compatibility matrix](compatibility.md#first-compatibility-matrix).
Follow a milestone link to its individual tasks. The order is a recommendation.
See the matrix for current results and intentional differences.

| Milestone | What should work by the end | How to demonstrate it |
| --- | --- | --- |
| [M1](tasks/m1.md) · Local instance | One Rust binary initializes PostgreSQL and serves instance information. | Restart it, interrupt database access and run the [acceptance checks](#m1-acceptance-checks). Covers part of C01. |
| [M2](tasks/m2.md) · App access | Register an app, issue an app token to a confidential client and revoke it. | Run C02 and C03. An app token has no user authority. Reject unauthorized grants and never expose the client secret on verification. |
| [M3](tasks/m3.md) · User access | Sign in, choose a profile, approve an app and complete the [S256 exchange](authentication.md#pkce-requirement). Publish the supported OAuth metadata. | Revisit C01. Verify the selected account. Reject code reuse, a wrong verifier and a removed membership. Other memberships keep working. |
| [M4](tasks/m4.md) · Local posts | Alice publishes a private post while Bob's follow request is pending. She approves Bob, edits the post and eventually deletes it. | Run C05, C06, C07 and C08. Check Bob's and Carol's access. Retry publication. Force a queue failure and verify the whole write rolls back. |
| [M5](tasks/m5.md) · Federation | Resolve an actor and exchange signed follows, posts, updates and deletions. | Run C04 and the [two-server test](compatibility.md#two-server-scenario) in both directions. Lose an acknowledgement, restart a worker and check the recipient sees one post. |
| [M6](tasks/m6.md) · Feeds and live updates | Page through [timelines](timelines.md) and subscribe over [WebSocket and SSE](streaming.md). | Disconnect, resume, revoke access and compare both transports. Test a high-follower account with combined and separate workers. |
| [M7](tasks/m7.md) · Rich posts | Add replies, boosts, quotes, polls and [media](media.md) in separate increments. | Verify visibility through nested posts, history, file previews and byte ranges after edits and blocks. |
| [M8](tasks/m8.md) · Discovery and notifications | Add [search](search.md), [inbox grouping and push](notifications.md). | Verify that two members with different permissions only see authorized results, counts and notifications. |
| [M9](tasks/m9.md) · Operator workflows | Complete [moderation](moderation.md), appeals, audit export and [recovery drills](operations.md). | Handle a report across servers. Restore a backup without reviving access, deleted posts or cancelled deliveries. |
| [M10](tasks/m10.md) · Client workflows | Sign in and publish from self-hosted Elk. Edit a profile from Mastodon for Android. | Run [Elk across two HTTPS origins](tasks/m10.md#m10-13) and [save and reopen a profile](tasks/m10.md#m10-18). Check the selected profile, audience and revocation. Keep public clients on S256. |
| [M11](tasks/m11.md) · Reading in the browser | Sign in to the [web client](web-client.md), choose a profile and read home, conversations and profiles with live updates. | Tell the [reading story](tasks/m11.md#m11-15) in three browser engines. Withdraw access and see pages and socket close. Check the budgets. |
| [M12](tasks/m12.md) · Taking part in the browser | Write to every audience with replies, quotes, polls and images. Manage relationships, inbox, search and lists. | [Exchange posts with a Mastodon peer](tasks/m12.md#m12-18). Interrupt every kind of write and compare what each reader can see. |
| [M13](tasks/m13.md) · Accounts and teams | Manage profile, sign-in, recovery, team rights and device alerts without an operator. | [Lose a device, recover access and hand over a profile](tasks/m13.md#m13-08). |
| [M14](tasks/m14.md) · Moderation in the browser | Handle reports and appeals, restrict people and servers and edit the instance in the [staff workspace](staff-workspace.md). | [Follow a case from report to appeal](tasks/m14.md#m14-17) and repeat it with v5.0.4 admin requests. |

Start M2 with the [confidential client policy](tasks/m2.md#m2-01). Default
unclassified clients to [public](authentication.md#pkce-requirement).
Start M3 by settling the [sign-in and recovery flow](tasks/m3.md#m3-01).
M11 through M14 add the web client. Each page follows the backend work it
needs, so other clients benefit from every new route as well.

Use synthetic accounts and isolated peers for these tests. Apply
permission checks and resource limits as each feature lands. Before M5
contacts any peer, enforce [outbound request restrictions](federation.md#request-signatures-and-remote-fetches),
domain blocks, signature checks and bounded retries. Public operation
requires abuse controls, working reports and suspensions, tested recovery
and measured capacity. Completing the table alone establishes no release
or compatibility guarantee.

## First runnable instance

An operator can initialize an empty database, start Fedis on loopback and
retrieve the same instance identity after a restart. Use the agreed
[single package](project-structure.md) with Tokio, Axum and SQLx.
PostgreSQL 19+ is the only service. No users, tokens, background workers,
outbound requests or public listener are needed for this milestone.

### Build in three steps

The [M1 task list](tasks/m1.md) splits these three steps into individual
sessions, starting with [the build and version command](tasks/m1.md#m1-01).

1. **Process.** Add the binary and library, validated configuration, a
   loopback listener and graceful shutdown. Test the router and a real
   socket. Reject invalid configuration before opening a listener.
2. **Database.** Embed the first migration in the binary. Separate
   migration and runtime credentials. Persist the canonical domain once.
   Verify startup, readiness and failure handling against real PostgreSQL.
3. **Discovery.** Serve the first public JSON response. Exercise the
   binary from an empty database through a restart, then compare the
   shared fields with the [reference test](experiments/mastodon.sh).

### Proposed commands

See the [disposable startup guide](../README.md#rehearse-local-startup).
Provide `DATABASE_URL` separately to each process using its own database role.

```sh
export FEDIS_DOMAIN=social.example
fedis migrate
fedis serve
```

- `migrate` checks the database, applies pending migrations as a single
  runner and initializes one instance row. A repeat with the same domain
  succeeds. A conflicting domain fails without changing the existing
  identity. Check an existing binding before applying further migrations.
- `serve` uses a bounded connection pool. Require the expected schema
  and matching domain at startup. The runtime role can read the binding
  and cannot modify it or run migrations. Serve on `127.0.0.1:8080`.
- Keep the public domain independent of the bind address and incoming
  `Host` or forwarding headers. Keep database credentials out of command
  arguments, responses and logs.

Start the local tests with at most eight pool connections, a one-second
deadline for readiness including pool wait and a ten-second shutdown
deadline. These are initial test settings. Revisit them with measurements.

### HTTP contract

| Request | Normal response | Database lost after startup |
| --- | --- | --- |
| `GET /health` | `200` and plain text `OK`, as in [Mastodon](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/health_controller.rb#L3-L6) | Still `200` while the process can respond |
| `GET /ready` | `200` when the instance can serve requests | `503` within a bounded deadline |
| `GET /api/v1/instance` | `200` and the public [legacy subset](compatibility.md#m10-12-legacy-instance-discovery) | `503` and a generic JSON error |
| `GET /api/v2/instance` | `200` and the JSON subset below, without authentication | `503` and a generic JSON error |

For v2 [instance discovery](https://docs.joinmastodon.org/methods/instance/)
start with `domain`, `title`, `version`, `registrations.enabled`,
`configuration` and `api_versions`. Default the title to the domain.
Report the Fedis build version, keep registration closed and return empty
objects for configuration and API levels until capabilities are available.
This is a partial response. The [reference](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/rest/instance_serializer.rb#L13-L18)
includes further fields. Keep C01 pending until the client contract and
OAuth metadata have been tested. Advertise only verified API levels.

## M1 acceptance checks

- [x] A clean checkout builds from the lockfile. Formatting, Clippy, unit
      tests and integration tests pass. Document one local start sequence.
- [x] A fresh PostgreSQL 19 database initializes twice with one identity.
      PostgreSQL 18 is rejected before any schema change. Concurrent
      initialization cannot silently switch the domain.
- [x] Startup fails with a nonzero exit on a missing or incompatible schema,
      wrong domain, unavailable database, standby or read-only transaction.
      No credentials appear in output.
- [x] The three routes satisfy the table over a real socket. A changed
      `Host` cannot change the domain. Unimplemented OAuth routes return
      `404`. M1 advertised no streaming, signup or federation. [M6-12](tasks/m6.md#m6-12)
      added the streaming URL.
- [x] Stop PostgreSQL under load. Liveness remains responsive, readiness
      fails and the connection count stays bounded. Restore the same
      database without data loss and recheck identity and schema before
      resuming service. A rollback requires the separate
      [reopening checks](operations.md#reopening-after-a-rollback).
- [x] On `SIGTERM`, stop accepting requests and exit within the drain
      deadline. Restart without migration and verify the same identity.
- [x] Record release-build idle memory and CPU for Fedis and PostgreSQL,
      peak connections, throughput, errors and p50/p95/p99 latency for
      discovery at 1 and 32 concurrent clients. Record hardware, pool size,
      warmup and test duration so later milestones can repeat the baseline.

### M1 startup evidence

Run the [full local checks](../README.md#full-local-checks) including
ignored Docker tests. The first six checks map to these results in order.

1. [M1-11](tasks/m1.md#m1-11) covers the clean build and command sequence.
2. [Migration tests](../src/database/migration.rs) exercise repeat and
   concurrent claims. [Preflight](../tests/preflight.rs) compares schema
   dumps before and after rejecting PostgreSQL 18.
3. [Server startup tests](../tests/serve.rs) check exit status, exact
   errors, empty stdout and absence of a listener on rejected starts.
4. [Socket probes](../tests/serve.rs) compare discovery JSON under spoofed
   headers. [HTTP tests](../tests/health.rs) cover OAuth paths and methods.
5. [The outage test](../tests/serve.rs) blocks 16 probes, counts at most
   eight runtime sessions, stops and restores PostgreSQL and checks that
   replacement identity and invalid migration history prevent readiness.
6. [Shutdown tests](../tests/serve.rs) cover idle and blocked requests,
   session cleanup, unchanged migration history and all three routes
   across a restart without migration.

### M1 resource baseline

Run `bash docs/experiments/baseline.sh` twice from the repository root.
Use the [local startup prerequisites](../README.md#rehearse-local-startup)
plus Python 3 and wrk on a Linux host with unified cgroup v2 and readable
container process titles in `/proc`. Keep port 8080 free and tracing off.
Each run builds the locked release, starts a fresh disposable database
and probes discovery once. Allow 3 s to settle before measuring idle for
10 s. At each load, one local wrk thread warms up for 3 s then a new wrk
process measures 10 s of continuous HTTP/1.1 GETs to
`/api/v2/instance` over loopback. Use the 10 s summaries below each warmup.

Measured Fedis 0.1.0 at `8648a11` (rustc 1.100.1, pool limit 8),
PostgreSQL 19.0 (Docker, tmpfs) and wrk f8eb608 on one Intel Core i9-14900K
host with 24 cores, 32 hardware threads, 124 GiB usable RAM and Linux 7.3.9.

| Run | Clients | CPU % Fedis / PG | Peak MiB Fedis / PG | Peak sessions | Req/s | Errors | p50 / p95 / p99 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | Idle | 0.00 / 0.02 | 4.9 / 71.1 | 1 | — | — | — |
| 2 | Idle | 0.00 / 0.03 | 5.2 / 72.6 | 1 | — | — | — |
| 1 | 1 | 31.47 / 31.91 | 4.9 / 77.0 | 3 | 6,941 | 0 | 0.149 / 0.236 / 0.540 |
| 2 | 1 | 31.57 / 31.97 | 5.2 / 77.5 | 3 | 6,584 | 0 | 0.153 / 0.256 / 0.584 |
| 1 | 32 | 75.48 / 142.43 | 5.4 / 88.4 | 8 | 27,140 | 0 | 1.097 / 1.509 / 1.577 |
| 2 | 32 | 75.45 / 141.28 | 5.9 / 88.6 | 8 | 27,271 | 0 | 1.058 / 1.536 / 1.606 |

CPU averages count one logical CPU as 100%. Fedis uses process ticks
(0.00 can mean below resolution) and RSS. PostgreSQL uses container
CPU time and total memory including tmpfs and cache. Sample memory and
runtime backend counts every 100 ms, so brief peaks may be missed.
Errors sum wrk socket, timeout and HTTP status errors. Latencies use
wrk's corrected histogram.

At one client, throughput fell 5% and p99 rose 8% on repeat. With 32
clients, throughput changed by less than 1% and p99 by about 2%.
Treat small differences as noise given two short runs and a shared host
with the load generator. Discovery says nothing about federation capacity.

#### M6-13 feed burst

Run the [load fixture](../tests/serve/feed_load.rs) twice on Linux with
Docker, readable process RSS in `/proc` and loopback port 8080 free.

```sh
cargo test --release --locked --test serve feed_load::burst -- --ignored --nocapture
```

Measured the server at `ce64cb4` on an Intel Core i9-14900K (24 cores,
32 threads), 124 GiB RAM, Linux 7.3.9 and rustc 1.100.1. Each layout
used a fresh PostgreSQL 19.0 container (two CPUs, 1 GiB, tmpfs).
Combined ran `serve`. Split paired the same HTTP library in a test child
with the CLI `worker`. Both ran one worker with four slots. Each process
had an eight-connection pool, so split also increased the connection budget.

One writer sent 18 sequential private posts (262–263 ASCII characters)
while a follower requested 32 home pages. The author had 1,024 active
local follows including 1,023 synthetic accounts without clients. Both
layouts switched to on-demand reads. Four user WebSockets shared the
follower's token. Two waited 50 ms before each read. Home times include
loopback HTTP and JSON decoding. Live delay starts before the POST and
ends when the client reads the frame, including any deliberate wait.

| Run | Layout | Burst ms | Peak RSS MiB | Peak jobs | Peak age ms | Drain ms | Home p50/p95 ms | Fast p50/p95 ms | Slow p50/p95 ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | Combined | 220 | 19.3 | 28 | 164 | 535 | 15/49 | 67/90 | 405/706 |
| 1 | Split | 77 | 37.1 | 36 | 238 | 679 | 12/66 | 165/226 | 503/924 |
| 2 | Combined | 116 | 19.6 | 31 | 214 | 647 | 14/36 | 85/131 | 453/851 |
| 2 | Split | 75 | 37.2 | 36 | 264 | 707 | 12/42 | 187/242 | 527/956 |

Sampled through drain with 5 ms sleeps between observations. Peak RSS
sums the API and worker processes, excluding the database and clients.
Queue depth includes leased jobs. Age measures time since the oldest
scheduled `run_at`. Drain runs from the final POST response until the
first observed empty `home` and `expand` queues. Sampling can miss peaks.
All 18 notification jobs remained pending for later milestones.

Each connection read all 18 expected IDs in order. With those clients
disconnected, the author sent a nineteenth post. After reconnect, the
follower's home page matched all 19 IDs newest first and a nonfollower's
page was empty. These checks cover local delivery only.

In both runs the split writer finished sooner but all 36 jobs accumulated
and live p95 rose. Slow readers fell behind without disconnecting. No
request failed in these release runs. An exploratory debug run saturated
the combined setup with a home 503 and WebSocket reset, so the benchmark
only builds with debug assertions off. Two short bursts with buffered
loopback sockets cannot establish a sustained rate or a disconnect limit.

## Database experiment

Run [`bash docs/experiments/bootstrap.sh`](experiments/bootstrap.sh) with
Docker. The fixture checks [server version](https://www.postgresql.org/docs/19/runtime-config-preset.html),
[recovery state](https://www.postgresql.org/docs/19/functions-admin.html)
and [transaction mode](https://www.postgresql.org/docs/19/runtime-config-client.html).
It uses a single-row constraint and `INSERT … ON CONFLICT DO NOTHING`.
A separate `SELECT` in the same [Read Committed transaction](https://www.postgresql.org/docs/19/transaction-iso.html)
checks which domain won the race.

In three runs the check rejected PostgreSQL 18 and a read-only PostgreSQL
19 session. A rolled-back insert left no binding. Of eight initializers
requesting two domains, the four requesting the stored domain succeeded.
The other four reported conflicts. The runtime role could read the domain
and could not change it. Restarting PostgreSQL preserved the binding.
The check also rejected a readable standby with the same domain.

The experiment tests SQL behavior in isolation. [M1-05](tasks/m1.md#m1-05)
also verifies the internal Rust migration runner. Domain binding, the Rust
startup path and HTTP integration remain open.
