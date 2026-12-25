# Operations and disaster recovery

## Backup and recovery decision

Keep one writable PostgreSQL primary. Run the same Fedis
binary on a single host or as [separate roles](architecture.md#deployment).
Use physical backups and continuous archiving in both layouts. Add a
standby when rebuilding from backup would take too long. Require the
[reopening checks](#reopening-after-a-rollback) after any loss of state.

## Recovery objectives

The recovery point objective (RPO) bounds lost committed data. The recovery
time objective (RTO) bounds time until safe service resumes. Use these
**provisional drill targets**
until tests on representative hardware establish what each deployment can meet.

| Failure | Deployment assumption | RPO | RTO |
| --- | --- | --- | --- |
| Loss of a small host | Replacement host and off-host backups available | 15 minutes | 4 hours |
| Loss of one large instance's primary host | Synchronous standby in a separate failure domain and independently durable media | No lost acknowledged writes | 15 minutes |

The small-host target assumes we can account for later access changes and
deletions. Losing the only copy of the last 15 minutes can make that
impossible. In that case the [reopening checks](#reopening-after-a-rollback)
take priority and the outage can exceed four hours. Operators who need a
bounded recovery even after total disk loss must preserve those changes
off-host before acknowledging them.

Test a site outage and a bad application write separately. Both fall
outside these targets. Restoring 10 TiB over a sustained 250 MiB/s link takes at
least 11.65 hours before validation. Large installations that need a shorter
outage must be able to attach a surviving copy or restore more quickly.
Record the last recoverable point, actual data loss, time to reopen and
time to drain the backlog. A missed objective must never bypass access checks.

## Releases and shutdown

`fedis migrate` expects two separately provisioned login roles,
`fedis_migrator` and `fedis_runtime`, and an empty schema created with
`CREATE SCHEMA fedis AUTHORIZATION fedis_migrator` before the first run.
Use ordinary roles without elevated privileges or membership in each other.
Before migration 0003, including on an existing installation, run
`CREATE ROLE fedis_operator NOLOGIN` once per cluster. Grant membership
only to trusted local operator logins for
[administrator and user management](administration.md) and
[client enrollment](authentication.md#confidential-client-enrollment).
Membership applies across databases in the cluster, so keep unrelated
instances in separate clusters.

The migrator owns the tables. Runtime receives schema usage and read access
to `fedis.instance` and `fedis._sqlx_migrations` for identity and version checks.
It can read `fedis.oauth_applications` and insert public registrations.
Column grants exclude the generated ID, confidential status and grant generation from
inserts, and runtime cannot update registrations.
A transaction advisory lock serializes initialization with a two-second
limit per lock wait. Under that lock the runner rejects a conflicting
domain before applying migrations. History, schema and the initial domain
commit together after a separate read verifies the stored value.

`fedis serve` runs HTTP and a [worker](jobs.md#claiming-and-finishing-work).
`fedis worker` runs the same loop without a listener. Both commands use
`FEDIS_DOMAIN` and the runtime login in `DATABASE_URL`.

By default `serve` listens on `127.0.0.1:8080`. Set `FEDIS_LISTEN_ADDR` to
a numeric IP address and nonzero port to change it. The [container
image](../README.md#container-image) sets `0.0.0.0:8080` for Docker bridge
networking. Restrict access to trusted peers and terminate TLS at the proxy.
The worker and migrator ignore this setting.

On Unix, send `SIGTERM` to either role. The process stops accepting
connections and starting new claims. Active requests, in-flight claims
and their handlers share eight seconds to finish. It then
closes the PostgreSQL pool by the ninth second, leaving
one second for process exit. A drain or pool timeout produces a nonzero
exit status. Restart the same role on the same schema and domain.

**Rehearsal.** Run `python3 tests/release/run.py` from the root with Cargo,
Python 3 and local Docker on Unix. The [driver](../tests/release/run.py)
builds three binaries in a temporary source copy and starts disposable
PostgreSQL 19. Only the two fixture workers include the [additive
migration](../tests/release/expand.sql). The first handles unit increments.
The second also handles a new queue kind carrying a variable increment.
Both use the normal lease and shutdown paths.

The drill pauses a three-row backfill transaction until both handlers
contend for the same counter. It disables a user, signals the first worker
to drain and releases the transaction. A trigger keeps old writes behind
the saved cursor visible in the new column. Each subsequent batch resumes
from the cursor in a fresh session. Rollback restarts the first worker
without reversing DDL. It must leave the new job unclaimed for the second
worker to finish after restart.

Runtime checks require **exact** migration versions and checksums. Stage
the expansion with a maintenance window and a rollback build that already
recognizes the expanded schema. The unmodified binary fails startup after
expansion. This drill covers synthetic local writes and membership access.
It does not establish a general rolling schema range or exactly-once peer
delivery.

**Proposal.** Keep migrations and releases compatible during a rolling upgrade.

1. **Preflight.** Ship the binary with a supported schema range and job
   payload versions. Check configuration, keys, free space and the latest
   tested recovery point. Use a separate migration role. Elect one migration
   runner and set a short lock timeout. Refuse incompatible startup.
2. **Expand.** Add compatible columns or tables. Keep explicit column lists
   in old and new queries. Build large [indexes concurrently](https://www.postgresql.org/docs/19/sql-createindex.html)
   outside transaction blocks. Inspect failed builds before retrying.
3. **Roll out.** On a small host, drain and restart in a maintenance window.
   On multiple hosts, upgrade consumers before producers emit new work.
   Start with one process, check errors and job age, then replace the rest.
   Keep both versions able to enforce the same access restrictions.
4. **Backfill and verify.** Migrate rows in resumable ID batches with a
   saved cursor. Throttle on replica lag, disk pressure and request latency.
   Check for missed concurrent writes before switching reads.
5. **Retire old fields.** Wait for old processes, queued payloads and the
   rollback window. Until then, rolling back the binary should leave new
   data intact. After an incompatible change, ship a corrective migration.

On shutdown, stop accepting requests and claiming jobs. Finish short
transactions, tell streaming clients to reconnect and set a drain deadline.
Let expired [leases](jobs.md#claiming-and-finishing-work) be reclaimed.
Never acknowledge uncommitted inbox work or mark interrupted sends complete.

Schedule [PostgreSQL upgrades](https://www.postgresql.org/docs/19/upgrading.html)
separately. Read release notes even for minor updates. Rehearse a major
upgrade on a restored copy, including extensions, indexes and rollback.
Establish a fresh backup and WAL archive for the new major version.

## What makes a usable backup

Follow the [Mastodon backup inventory](https://docs.joinmastodon.org/admin/backups/)
for data, uploads and application secrets. Track a recovery point across
all three. A recent database backup alone cannot establish the instance RPO.

| Component | Capture and verify |
| --- | --- |
| PostgreSQL | Start with daily [physical base backups](https://www.postgresql.org/docs/19/app-pgbasebackup.html) and continuously archive write-ahead logs (WAL) and timeline history. Include all tablespaces. |
| Local media | Copy immutable full-size objects, custom thumbnails and held evidence to independent storage. Verify key, length and checksum for the selected database state. |
| Identity and secrets | Preserve canonical hostnames, actor identity and signing material, VAPID keys, MFA encryption keys and all required key versions. Protect access to backup decryption keys separately. |
| Runtime | Retain configuration, database access rules, binary version, migrations, backup inventory and the procedure for restoring them. |

Protect [encrypted offline copies](https://www.cisa.gov/sites/default/files/2023-10/StopRansomware-Guide-508C-v3_1.pdf#page=5)
with independent credentials. Test restoration without the original host
or its secret store. Keep application roles unable to delete backup history.
Restrict and log backup access. Preserve the [audit export](moderation.md#audit-recovery-drill)
separately from the database rollback boundary.

Use [continuous archiving](https://www.postgresql.org/docs/19/continuous-archiving.html)
to storage outside the primary's failure domain. Acknowledge a WAL segment
only after durable storage. Prevent overwriting different content under
the same name. On quiet hosts, bound the delay until a segment closes with
`archive_timeout`, allowing time for upload and verification. Monitor actual
archive continuity and media copy lag. An interval setting cannot guarantee
an RPO during an outage.

Record the database system ID, major version, timeline, WAL range, media
inventory and key versions with each recovery set. Advance the advertised
recovery point only through verified coverage. Retain the necessary base
backup, uninterrupted WAL chain and matching files for the full recovery
window. Coordinate [media cleanup](media.md#deletion-and-recovery) with
retention. Regenerate previews and fetch remote cache entries on demand.
Run [`pg_verifybackup`](https://www.postgresql.org/docs/19/app-pgverifybackup.html)
and automate isolated restore drills on a schedule and before major changes.

### Recovery set drill

Run [`bash docs/experiments/backup.sh`](experiments/backup.sh) with Docker.
The source writes a physical backup and WAL to an archive volume. It
copies a domain configuration and three immutable objects and encrypts
two synthetic signing key versions with a random password kept on a
second volume. The runtime SQL role cannot read server files or write
the archive. The source container exits before four network-isolated
containers mount the volumes read-only and restore into empty storage.

On PostgreSQL 19.0, system `7722149619888123927`, timeline 1, the base
started at `0/02000028`. Replay reached the named point `common` at
`0/04000390` in segment `000000010000000000000004`. This was the last
verified common point. The recovered inventory matched the manifest by
kind, name, length and SHA-256, including the decrypted keys. Removing
the target segment prevented replay. Withholding the older signing key
or held evidence separately allowed replay but blocked verification.

The script deletes both volumes on exit. This tests a single timeline,
synthetic rows and local files on one Docker host. It does not exercise
bucket retention, application startup, a separate physical failure domain
or production key custody. The database owner and Docker administrator
are trusted. Keep the [audit export](moderation.md#audit-recovery-drill)
independent and reconcile later restrictions before reopening.

### Small-host replacement drill

Run [`bash tests/replacement/run.sh`](../tests/replacement/run.sh) from
the repository root on x86-64 Linux. Use Docker with postgres:19, Cargo,
GNU tar, cpio, binutils, glibc, ip, curl, QEMU and KVM. Set `KERNEL` to an
absolute kernel path if it differs from `/boot/vmlinuz-linux`. The kernel
needs built-in virtio PCI and block drivers, serial console, devtmpfs,
initramfs and SysRq. The harness packs the debug build and PostgreSQL
userspace into a temporary initramfs. Each VM gets two CPUs, 2 GiB RAM,
a fresh root filesystem and no network adapter. Only loopback is available.

The [guest](../tests/replacement/init) migrates a fresh cluster. The
source writes a physical base, WAL, domain, synthetic media object and
actor wrapping key to a host-backed disk. After the recovery point the
only writer commits an application rename and revokes a bearer. It saves
the affected user ID on another disk and passes an inventory checksum to
the harness over the serial console. Source RAM and database disappear
on reset. Replacement VMs can only read the supplied disks.

Both restores verified the base and paused at `covered` on timeline 1
at `0/030DF728`. The rename was gone and the bearer still valid in SQL.
With complete history, the replacement verified the inventory, resumed
replay, disabled the affected user pending recovery and checked that
the grant and all jobs were absent. A fresh base passed `pg_verifybackup`.
Only then did the guest enable runtime login and start `fedis serve`.
With the history disk withheld, replay stayed paused, runtime login
failed and Fedis stayed offline.

The harness sampled host uptime at serial markers just before the restore
point, at simulated loss before source reset and after local HTTP probes
returned 200 for `/ready` and 401 for the revoked bearer. Recovery time
includes replacement boot. The VM image and off-host disks were available
at loss. Two runs of server code at `38cbc12` with rustc 1.100.1,
PostgreSQL 19.0, QEMU 11.2.0 and Linux 7.3.9 gave these results.

| Run | Lost acknowledged changes | Loss window (target 15 min) | Safe local service (target 4 h) |
| --- | --- | ---: | ---: |
| 1 | One rename | 0.22 s | 1.11 s |
| 2 | One rename | 0.20 s | 1.17 s |

Both samples met the provisional targets. They test separate virtual
hosts on one physical machine with memory-backed databases. They exclude
hardware provisioning, remote transfer and production volumes. The
trusted fixture knows every access change. Its disposable disks contain
synthetic data in plaintext. It has no signed actors, attached uploads,
pending sends or external caches. Use the [rollback drill](#fedis-rollback-drill)
for more complex reconciliation.

## Database failure

1. Stop admitting writes and pause jobs when the primary is unreachable.
   Return `503` for requests that cannot safely complete. Close streams
   whose grants cannot be verified. Never authorize a private read or
   delivery using stale membership or moderation data.
2. Isolate the previous primary and its workers from clients, storage and
   outbound delivery. Establish that it cannot accept writes again before
   [promoting a standby](https://www.postgresql.org/docs/19/warm-standby-failover.html).
   An unreachable server can still be running. Use a single authorized
   operator or a failover controller with reliable fencing.
3. Check replication and replay positions. For a planned switch, stop writes
   and wait for the standby to replay the final commit. For the zero-loss
   host failure target, use [synchronous replication](https://www.postgresql.org/docs/19/warm-standby.html)
   with durable flush and promote a standby known to contain the acknowledged
   writes. A missing synchronous standby can stall commits. Never silently
   reduce durability. If the last committed position is uncertain, use the
   [recovery checks](#reopening-after-a-rollback) before admitting traffic.
4. Route all roles to the one writable primary. Recreate pools, invalidate
   old leases and reconnect stream readers. Verify archiving on the new
   timeline. Rebuild a standby before claiming redundancy again.

### Primary outage drill

Run `cargo build --locked` then `python3 tests/outage.py` from the repository
root with Docker. The drill publishes random loopback ports for Fedis.
PostgreSQL 19 containers share replication sockets and an archive volume.
Synthetic media lives outside Docker. All copies share a host, so this
measures a database outage with surviving storage, not a site failure.

First stop the synchronous standby and observe a commit waiting in
`SyncRep` until restart. For the primary outage, record the media digest,
revocation, eight leased jobs and flush position. Kill the worker and remove
the primary container and its data before promotion. Require replay through
the recorded position, rebuild synchronous replication, check the data,
expire leases and reject completion with an old token. Verify new timeline
archiving before restarting the worker. Measure downtime from fencing through
the first observed completion via the fresh pool, then time the remaining
drain. Finally replay a pre-outage base using only archived WAL through the
post-drain restore point and check the paused database.

### Primary VM loss

Run [`bash tests/failover/run.sh`](../tests/failover/run.sh) from the root
with the [replacement prerequisites](#small-host-replacement-drill), Python 3,
mkfs.ext4, zstd and kmod. Use the running kernel with built-in ext4 and
virtio_net available as a zstd-compressed module. Allow two concurrent 2 GiB guests.
The [controller](../tests/failover/run.py) connects each replication pair
by a private Unix socket. No host bridge, published ports or external sinks.
Each guest has its own kernel and 768 MiB ext4 disk. A separate read-only
disk holds a 4 KiB synthetic object independent of the primary VM.

The [guest](../tests/failover/init) verifies a working bearer and worker
with synchronous streaming active. Commit the media digest, account disable
and eight leased jobs together. Check denial and remote flush. Start the
clock at SIGKILL of the whole primary VM, including API and worker. Only
after confirmed exit send the recorded position to the standby. Require
replay through it before promotion. Build another synchronous standby on
a new VM, verify the digest against the surviving bytes and the controller,
check account and queue state, expire leases and reject stale completion.
Require a timeline 2 archive segment before starting a fresh server.

Two PostgreSQL 19.0 runs lost zero acknowledged fixture writes through
`0/030E6FD8`. Seconds since fencing, observed via serial console, were

| Run | VM exited | Promoted | Safe read | Safe write | Queue empty |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 | 0.013 | 0.059 | 1.333 | 1.405 | 3.327 |
| 2 | 0.011 | 0.085 | 1.350 | 1.421 | 3.774 |

Read required readiness, HTTP 401 for the disabled user's bearer and
HTTP 200 for instance discovery. Write required HTTP 200 on app registration
and the stored row. A new worker drained eight jobs in another 1.922–2.353 s.
Both met the zero-loss and 900 s targets for this guest failure. The
hypervisor and underlying storage are shared. Physical host loss, independent
media hardware, detection delay, production routing and representative
database size remain untested.

## Reopening after a rollback

An application error can replicate to every standby. Prefer restoring the
affected rows from an isolated copy into the current database when possible.
For a full point-in-time recovery, use the following order.

1. **Isolate.** Block ingress and egress outside the restored database.
   Stop API, streaming, federation, email, push, cleanup and other workers.
   Preserve the latest available state and logs for comparison. An older
   database can contain both a valid-looking grant and a pending send.
2. **Restore.** Select a verified base before the target, the intended
   timeline and a known-good [recovery target](https://www.postgresql.org/docs/19/runtime-config-wal.html).
   Restore into an empty location and replay archived WAL. Verify the
   actual stopping point, schema, domain, actor keys and local media against
   trusted records. Keep missing or mismatched objects inaccessible.
3. **Reconcile later changes.** Compare with a trusted later copy or an
   independently retained, complete history. Reapply deletions and tombstones,
   narrower audiences, blocks, suspensions, membership removals and evidence
   holds. Preserve the audit history outside the restored timeline. With
   incomplete history, keep affected accounts, content and sends isolated.
   If the affected set cannot be bounded, keep the instance offline. A base
   backup cannot reveal what happened after it was taken.
4. **Invalidate stale access.** After a rollback, invalidate restored sessions,
   OAuth grants and codes, recovery links and [push subscriptions](notifications.md#web-push).
   Verify later changes to login addresses, passwords, MFA, recovery codes,
   staff grants and team ownership before allowing sign-in. Require trusted
   account recovery where credentials may have reverted. Rotate exposed
   secrets. Never silently replace a lost federation identity.
5. **Reconcile external effects.** Protect [IDs](identifiers.md#allocating-local-ids)
   and object URIs already issued after the target from reuse. Reconcile
   queued work against the later state. Retire obsolete sends, enforce the
   current audience and preserve [activity IDs](jobs.md#keeping-slow-peers-isolated)
   on safe retries. Assume a peer may already have accepted a delivery.
   Hold ambiguous sends for review. Expire old leases only after fencing.
6. **Reopen in stages.** Purge obsolete public caches. Rebuild derived data
   from verified records and start a fresh [streaming](streaming.md#recovering-from-a-gap)
   history. Test a revoked login, removed team member, deleted post, protected
   file and pending delivery. Verify backups on the new timeline. Enable
   client traffic and then outbound workers with bounded concurrency.

### Fedis rollback drill

Run `cargo build --locked` and [`python3 -B tests/rollback.py`](../tests/rollback.py)
from the repository root with Docker. The drill migrates a disposable
PostgreSQL 19 instance and takes a verified base backup. The only writer
records a restore point before a bad profile edit. It then deletes a public
post, revokes the owner's grant, reserves another actor and status, and
removes a manager. It saves [later records](../tests/rollback/export.sql)
outside the restored database. The harness keeps the file checksums and
last acknowledged WAL position separately and removes the source.

Three restores reached the named point on timeline 1. Each had networking
disabled, no TCP listener, no Fedis logins and no workers. In a read-only
probe with runtime privileges the grant worked, the manager had access,
the Note was public and a leased Create was still deliverable.

- A checksummed export ending before the membership removal left WAL replay
  paused and runtime login disabled. A truncated tombstone file in the
  complete export stopped reopening independently.
- With complete records, [reconciliation](../tests/rollback/reconcile.sql)
  disabled both logins pending recovery, invalidated sessions, grants, codes,
  recovery proofs and push subscriptions, removed the manager and reset
  streaming history. It kept the later actor reservation and both tombstones,
  fenced the old lease and expanded the Delete. [Checks](../tests/rollback/check.sql)
  compared the queue to the later destination and activity URI and forced
  an ID collision. A new base backup passed `pg_verifybackup`.
- Only then could a local `fedis_runtime` client connect over a Unix socket.
  Stale access and lease completion failed. A second connection claimed
  just the Delete and rolled back. All three runs kept the original one
  charged attempt and zero sends.

These are synthetic SQL probes on one host. The fixture has one destination,
no media, signing keys, other credentials or external caches and no ambiguous
delivery. The harness knows every writer and which records cover this incident.
Matching checksums alone cannot establish that coverage. Keep the instance
offline without a trusted end point and a complete account of later changes.
The fixture SQL is specific to these rows. No HTTP or transport process runs.

## Health and alerts

Keep HTTP `GET /health` local. `GET /ready` checks the runtime identity,
writable primary, migration history and domain within 950 ms. For both
`serve` and `worker`, set `FEDIS_OBSERVE=1` to emit a JSON line under
`fedis` on stderr at startup and 30 seconds after each sample. Collect
privately. A missing sample for two minutes warrants investigation.

* `pool_size`, `pool_idle` and `pool_limit` precede the probe. Hold every
  connection to test saturation. Alert after two full samples with zero
  idle connections or immediately on a failed `database` check.
* `api` mirrors the database check. `streaming` adds batch read permission.
  Both appear only on `serve`. `worker` checks claims and live publication.
  Configured `federation`, `push` and Linux x86-64 `media_jobs` check delivery
  claims, push attempts and media input respectively. Treat false or
  missing expected roles as degraded. Revoke batch read in a disposable
  instance to isolate streaming. These are dependency probes. Verify actual
  progress through queue ages, synthetic requests and socket reads.
* On Linux x86-64 with configured storage, `media_list` opens the configured
  store afresh and reads one cleanup page. Test by denying list access.
  Alert on false and monitor write failures and space separately.

A failed job, relationship command, reaction, edit or deletion leaves one line on
stderr with the kind of work and the reason, for example `relationship command
follow failed: PostgreSQL error 55P03`. The [error code](https://www.postgresql.org/docs/19/errcodes-appendix.html)
`55P03` means that a lock was not free within a second and `40P01` a deadlock.
Repeated ones point to a conflict between statements, and the PostgreSQL log
names them. `out of time` and `no free connection` point to load instead. The
line names neither people nor posts.

Run [observe.sql](experiments/observe.sql) once per minute on the primary
with a separate trusted collector. Use a read-only transaction, a short
statement timeout (start with five seconds) and a fixed `pg_catalog` search
path. It needs schema usage, SELECT on the referenced columns and access
to replication statistics. Keep runtime grants unchanged. Count timeouts
as missing data. Aggregates can scan large tables. Export only the result,
never query errors. Keep labels to the fixed role keys above and the
literal queue list in the query plus `other`. Absent queues are empty.
Never label by peer, object, account, search, message or credential.

Suggested initial alerts and isolated drills follow.

| Signal | Trigger and exercise |
| --- | --- |
| Queue depth and overdue seconds | Stop workers. Alert on five minutes past earliest scheduled run or lease expiry. Depth includes delayed work. Check sustained growth in unbatched live changes too. |
| Peers cooling | Fail two connections to one origin. Investigate sustained cooldowns separately from readiness. |
| Replica count, unknown replay positions and maximum known replay gap | Pause replay while writing. Alert on missing expected senders, unknown required replay positions or a growing byte gap over five samples. Compare to the recovery budget using measured write rates. |
| Archive enabled, failures, last failure outstanding and age | Fail the archive command and switch WAL. Alert on disabled required archiving, any increase in failures, an outstanding failure or missing/stale success beyond the recovery budget. Track resets. |
| Database and referenced media bytes | Fill a disposable volume. Compare trends with filesystem free bytes and bucket quota. Alert before remaining capacity falls below a day of peak growth. Include WAL and unreferenced objects in external measurements. |

Archiver statistics cannot prove continuous coverage. Periodically commit a
known write even on quiet instances, force segment completion in drills and
verify every required segment and timeline history through replay to that
write. Alert on gaps, media copy backlog beyond the recovery objective,
missing key versions and overdue restore tests. Track rising API errors at
the proxy by status class only.

## PostgreSQL 19 recovery drill

Run [`bash docs/experiments/recovery.sh`](experiments/recovery.sh) with Docker.
Three fresh PostgreSQL 19.0 runs completed the same sequence.

- Take and verify a physical base backup. Start a streaming standby. Run
  an old prepared insert after adding a nullable column. Revoke one grant
  and delete one post. Create a [named restore point](https://www.postgresql.org/docs/19/functions-admin.html).
- Make a bad edit followed by a second legitimate revocation and deletion.
  Wait for replay and stop the primary. Promotion preserved both restrictions
  and the bad edit. Save the verified deletion IDs from this later copy.
- Withhold the later WAL and confirm that the named recovery fails. Restore
  with the archive. The bad edit disappeared, but the second grant, deleted
  post and cancelled job all returned. Reject a mismatched media file and
  verify the replacement. Invalidate all three grants, reapply the two
  deletions and confirm that only the intended post remains and no send is pending.

This tests a controlled switchover and recovery in one isolated container.
The history is known, the media sample is synthetic and storage is in RAM.
See the [primary outage](#primary-outage-drill), [backup](#recovery-set-drill)
and [Fedis rollback](#fedis-rollback-drill) drills for additional failure
cases. Measure on representative hardware before committing to recovery times.
