# Background jobs and federation delivery

## Decision

Keep pending work in PostgreSQL 19. Run the same worker loop
inside the server or in [separate processes](architecture.md#deployment).
Use short, renewable reservations (leases). A job can run more than once.

## Publishing

In the [publish transaction](project-structure.md#publishing-a-post), save
the post, its audience, the outgoing activity and the jobs needed to prepare
home timelines, notifications and remote delivery. Store an immutable reference
to the content version for each [activity URI](identifiers.md#one-post-on-two-servers).
Return success after commit. Enumerating followers can wait.

Each feature owns its work records. The shared `jobs` table holds only an
identity key, a kind, a work ID, a due time, a lease expiry and a generation.
Enforce one pending row per `(kind, work_id)`. The job kind determines what
the ID refers to.

| Kind | Work ID | Unit of work |
| --- | --- | --- |
| Home | Post event | Insert a batch of [home entries](timelines.md#from-publication-to-a-home-page) |
| Notifications | Source event | Create a batch of eligible [notifications](notifications.md#from-an-event-to-the-inbox) |
| Mail | Pending message | Send one [account message](#mail-delivery) |
| Web Push | Pending send | Attempt delivery to one [subscription revision](notifications.md#web-push) |
| Media | Upload version | Produce one set of [renditions](media.md#from-upload-to-post) |
| Media fetch | Remote source ID | Fill a [remote cache entry](media.md#remote-cache) |
| Inbox | [Verified envelope](federation.md#receiving-an-activity) | Check authorship and recipient eligibility before applying a delivery |
| Federation expansion | Activity | Resolve a batch of recipients and record pending sends |
| Federation delivery | Destination origin | Attempt one eligible send |

Migration 0117 routes new and pending Accept, Reject and Delete activities
to `incoming_response`. The worker checks follow decisions against the
original request and current generation. Quote responses and Note deletions
use their own authorship checks. A rejected or duplicate activity completes
without applying changes. Receipt removal and job completion commit together.
Migration 0122 routes pending and new follows, reactions, Undo, Questions,
votes and Note or Question Updates to `incoming_activity`. Unrecognized
objects stay in `inbox`. With federation configured, the ordinary worker
handles both `incoming_activity` and `incoming_note` with `inbox_step`.
This function locks the lease and commits receipt removal and effects
with job completion. A lost lease rolls the transaction back. A network
step releases the database connection, then rechecks the lease before
applying results. Missing Creates, concurrent edits and failed origin
reads retry after 2, 4, 8, 16, 32 and 64 seconds. After that budget,
a still unresolved receipt is discarded without changing the post.

The worker schedules `poll_close` by local poll ID and expiry. It queues
the final tally on the current post version. The `expand` worker resolves
outstanding mentions before expanding the publication, quote changes and
tallies. `incoming_activity` also handles verified QuoteRequests, including
signed reads of same-origin instruments. `quote_revoke` walks previous
deliveries and public contacts in batches of 64. Actor Updates use the
existing `actor_update` queue for profile saves and moderation changes.

In M4, `fedis.post_events` records one ID per post and version, without
copying content. After writing the post, call `posts::store::record_event`
and pass its ID to `jobs::enqueue` in the same transaction. Roll back on
any error. The private SQL helpers in [migration 0027](../migrations/0027_jobs.sql)
let an authorized publish function perform the same writes. Enqueue leaves
an existing pending job's schedule, lease and generation unchanged.

Save batch progress and its effects together. On retry, enforce uniqueness
in the feature tables as well. A completed job row will have been removed.
For example, inserting the same `(account_id, post_id)` twice must leave
one home entry. Give media, local work and network calls separate concurrency
budgets so slow uploads or offline peers leave capacity for local readers.

## Claiming and finishing work

1. Reserve only as many jobs as there are free worker slots. Select due
   rows by kind with [`FOR UPDATE SKIP LOCKED`](https://www.postgresql.org/docs/19/sql-select.html#SQL-FOR-UPDATE-SHARE).
   In the same statement set `lease_until`, increment `generation` and return
   the rows. Commit and release the connection before doing external work.
2. Use `coalesce(lease_until, run_at)` as the next eligible time. Index it
   between `kind` and `id`. An abandoned job automatically becomes eligible
   when its lease expires. Use the [database clock](https://www.postgresql.org/docs/19/functions-datetime.html#FUNCTIONS-DATETIME-CURRENT)
   for all lease comparisons.
3. In a short transaction, check ownership before applying results. Guard
   completion, renewal and rescheduling with the same condition.

   ```sql
   WHERE id = $1 AND generation = $2 AND lease_until > clock_timestamp()
   ```

   If the guarded write affects no rows, roll back any local effects.
   On success remove the job. For another batch or retry set `run_at` and
   clear `lease_until`. Keep the generation monotonic across batches.

[Migration 0028](../migrations/0028_job_leases.sql) grants the runtime
login access to lease functions while keeping the table private.
`jobs::claim` takes the number of free slots and returns at most 64 leases.
Each claim or successful `Lease::renew` sets expiry one minute ahead.
`Lease::finish` locks and checks the row, runs a local write callback,
then checks ownership again before committing. The callback returns
`None` to remove the job or `Some(seconds)` to release it for another
attempt. A false result from renewal or completion means stop processing.

Use an HTTP deadline shorter than the remaining lease. Renew long media
jobs while processing. A late worker can still have sent an HTTP request.
If the peer accepted it just before a crash, the next worker retries with
the same activity URI. [ActivityPub inbox deduplication](https://www.w3.org/TR/activitypub/#inbox)
uses this ID. Fedis cannot guarantee exactly one remote side effect.

Each `fedis serve` or `fedis worker` process runs up to four handlers.
With `FEDIS_ACTOR_KEY` configured, two slots poll for deliveries using
one shared HTTPS transport. Without the key, deliveries remain pending.
The remaining slots claim `expand` jobs first and fall back to the synthetic
`worker_test` no-op queue. Each expansion commits up to 64 candidates
with its cursor and lease completion. A full page schedules another claim
immediately.
Each claim and completion rechecks the instance binding and migration
history on its database connection. Empty polls and claim failures back
off from 100–199 milliseconds to 1–2 seconds with jitter. A successful
claim resets the delay.

### Lock order in M12-11a

A request and a worker that each hold what the other needs both wait until
one of them gives up after a second. The person gets a 503 or the worker keeps
its lease for a minute. Two rules in [migration 0150](../migrations/0150_lock_order.sql)
prevent that.

1. A worker that fills home, writes alerts or ends a poll locks its own job
   first. After that it waits only for profiles in `fedis.accounts`, in ID
   order. Posts, follows, likes and quotes it takes with `SKIP LOCKED`. If one
   of them is busy, it gives the job back and it becomes due at once.
2. Requests and incoming activities lock the local profiles they need in ID
   order before anything else, usually with `fedis.lock_profiles`. A reaction
   needs the author as well, because the search record of the post locks them.
   Whoever cancels jobs of a post calls `fedis.cancel_post_jobs`, which leaves
   out running ones. Such a job finds the post held or changed and does nothing.

Removing [old alerts](notifications.md#how-long-alerts-stay) is no job and never waits. It skips busy
profiles as well.

`fedis.hold_posts` takes posts for a worker. After its locks a worker has to
read again what it is about, because anything can have changed until then.

To find the sides of a new conflict, set `deadlock_timeout` below the
`lock_timeout` of one second in a test, for example to 100 ms. PostgreSQL then
logs every statement of the circle. `cross` in `src/jobs/tests/home_locks.rs`
stops one side at a chosen lock.

Staff commands about an account call `fedis.lock_subject`. Besides the order it
leaves the subject open for foreign keys, because a worker that holds the
moderator's profile may be writing an alert from the subject. Until
[M14-08](tasks/m14.md#m14-08) `account_action` crossed it there. Since [M14-10](tasks/m14.md#m14-10) `freeze_login` calls it as well, so
decisions about a profile become visible in the order of their IDs.

The worker that rewrites links holds several posts of one author and can cross
a request that needs two of them. That was found by reading and never observed.

When publication enqueues real work, wake local workers after commit.
Consider [`LISTEN` and `NOTIFY`](https://www.postgresql.org/docs/19/sql-listen.html)
if idle polling costs too much or delays work across hosts. Always check
the table on startup, after reconnecting and when scheduled work falls due.

## Keeping slow peers isolated

Mastodon v5.0.4 [batches inboxes](https://github.com/mastodon/mastodon/blob/v5.0.4/app/workers/activitypub/raw_distribution_worker.rb#L9-L16)
and [retries delivery with jitter](https://github.com/mastodon/mastodon/blob/v5.0.4/app/workers/activitypub/delivery_worker.rb#L11-L21).
For Fedis, separate the destination of a message from the unit of scheduling.

- **Delivery.** Store the activity ID, exact [inbox](timelines.md#what-a-million-followers-means)
  ID, origin ID, attempts, next attempt, outcome and last error category.
  Deduplicate by activity and inbox. Retain the outcome through expansion
  and retries so replaying a batch cannot recreate completed sends.
- **Scheduling.** Start with one leased job per origin (scheme, host and
  effective port) across all processes. A backlog of 10,000 sends to one
  origin occupies one slot. Index pending deliveries by origin, due time
  and ID. Increment the selected delivery's attempt count in the claim
  transaction. Apply retry limits per delivery, independently of the job
  generation.
- **Concurrent arrivals.** Enqueuing and finishing both lock the same
  scheduling row first. [Upsert](https://www.postgresql.org/docs/19/sql-insert.html)
  it on enqueue, preserving any live lease. Under [Read Committed](https://www.postgresql.org/docs/19/transaction-iso.html#XACT-READ-COMMITTED),
  check pending items in a new statement after taking the lock. Remove the
  row only when empty. Otherwise schedule the next eligible item, respecting
  any origin cooldown. Put immediately ready origins at the back of the queue.
  When expanding a batch, lock the affected origins in a consistent order.

Recheck audience and destination before sending content. Preserve order for
related changes to the same object and inbox. Cancel obsolete content on
deletion and retain enough routing information to send a `Delete` to peers
that may already have the object. A delayed `Create` must never be rebuilt
from the latest edited text.

On transport errors, HTTP 429 or transient server failures, use capped
exponential backoff with jitter and respect a valid [`Retry-After`](https://www.rfc-editor.org/rfc/rfc9110.html#section-10.2.3).
Pause the origin on repeated connection failures. A permanent failure of
one inbox affects only that delivery. Stop exhausted or permanent failures
and retain a bounded failure record for inspection and deliberate replay.

[Migration 0040](../migrations/0040_delivery.sql) schedules existing and
new deliveries using the authority of each canonical HTTPS inbox. Claim
with `fedis.claim_deliveries(slots)` and commit before HTTP. Each row
returns the job ID, generation token and delivery ID. Pass the first two
to `fedis.finish_delivery(job, token, result, retry_after)` with a delay
in seconds (default zero). Generic claims and completions exclude this queue.

- `sent` and `permanent` finish one delivery.
- `temporary`, `connection` and `limited` retry with jitter starting at
  10–20 seconds, doubling up to 300 seconds. A longer peer delay wins.
  Rate limits, temporary failures with a peer delay and consecutive
  connection failures pause the origin until the retry time.
- Six claims exhaust one delivery, including abandoned attempts. Recovery
  after the last lease expires records exhaustion without another send.

`outbound::deliver_one` claims one origin and signs the stored activity with
the local author's key. It checks [the route](../migrations/0041_delivery_target.sql)
before signing and again before each HTTP write, including signature
negotiation. It releases the database connection for network I/O and caps
the transport deadline at the remaining lease less 250 ms. A 2xx records
peer acceptance only. A stale lease cannot commit the result.

[Publication](federation.md#sending-a-post) supplies `outbound_creates.payload`
before expansion. Missing or mismatched payloads and ineligible routes
fail permanently. This includes pre-0044 Creates with no stored payload.

Bound pending work as well as running tasks. Pause expansion for backlogged
destinations without blocking healthy ones. If the remaining durable storage
budget cannot cover a new publication, reject it before commit. Never drop
an accepted activity to free a worker slot.

## PostgreSQL 19 experiment

Run `bash docs/experiments/jobs.sh` with Docker. The [script](experiments/jobs.sh)
starts a disposable PostgreSQL container without network access. The lease
length, batch size and client count are test inputs.

In three PostgreSQL 19.0 runs, eight concurrent sessions each claimed 125
batches of 16 jobs. All 16,000 IDs were claimed once per run. In a separate
fixture, the eight oldest deliveries all targeted one origin. With one
reservation per origin, seven other origins could proceed while the first
held a lease. Ending that session and forcing expiry allowed recovery.
The stale completion failed and a delayed retry stayed out of the ready set.
Two clients also submitted and finished work concurrently for 500 origins.
Each new delivery retained a ready job after the previous send completed.

This tests scheduling only. Next, exercise [real peer failures](architecture.md#what-must-hold-in-both-deployments)
and sustained load between two busy instances. One request at a time
may limit throughput there. Measure the age of the oldest ready job of
each kind, backlog per origin, retry rates, lease expiries,
WAL volume and [vacuum activity](https://www.postgresql.org/docs/19/routine-vacuuming.html)
before increasing per-origin concurrency or setting queue and retry budgets.

## Mail delivery

[Migration 0104](../migrations/0104_mail.sql) links each private outbox
row to a single job. [Public signup](../migrations/0106_public_signup.sql)
uses a separate outbox tied to the anonymous browser because the account
does not exist until activation. The HTTP handler commits the digest or passkey change,
outbox and job together. The job carries an opaque reference. Only the
random proof is encrypted with XChaCha20-Poly1305 under the external
[mail key](administration.md#mail-delivery). Authentication binds the
purpose, recipient and digest. Notices have fixed text and authenticate
the replacement handle digest. The random nonce supplies a stable
Message-ID. No verification path decrypts a message.

Both worker modes check lease ownership, remaining lifetime, live proof
or replacement handle, and any bound anonymous session before submitting
mail outside the transaction. Delivery ends at the original deadline, at
most 15 minutes, including for notices. Enrollment also expires with the
handoff. Each attempt has at most six seconds. Network failures, timeouts
and transient replies retry after 5, 10, 20, 40, 80, 160 and 320 seconds
while valid. Eight leased attempts include crashes. A process killed after
acceptance may send the same message twice after the one-minute lease
expires. The same proof, Message-ID and original deadline apply. There
is no additional use or extension.

Acceptance, permanent failure, retry exhaustion or invalidation deletes
the job and cascades to its ciphertext. Verification digests survive
delivery until use, replacement or expiry. Each worker checks for expired
records at startup and every ten seconds as capacity permits, including
without SMTP configured. Each indexed pass takes up to 64 per category
with locked rows skipped. It clears handoffs, confirmations, recovery
links, appeal keys, expired ceremonies and recovery interactions and
deletes overdue mail jobs. Backlogs drain over successive passes.
No terminal mail history is retained. Account and staff audit history
is independent. Database backups and WAL follow their own retention.
