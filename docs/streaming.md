# Streaming

## Decision

Keep client connections and subscriptions in the Rust process
that accepted them. Share a short log of committed changes in PostgreSQL.
Every streaming process reads the log independently. One change can reach
many devices without a database connection or a delivery row per socket.

## From a post to a live update

1. **Record the change.** In the transaction that creates, edits or deletes
   a post, record pending streaming work. Include the event kind, object ID,
   revision and routing information. Keep enough of the previous audience
   to route deletions. Publish [notification events](notifications.md#from-an-event-to-the-inbox)
   when their own records commit. A [home timeline](timelines.md) entry is
   optional for live delivery.
2. **Publish a batch.** A [worker](jobs.md) groups pending changes. In a short
   transaction, advance one counter row with `UPDATE ... RETURNING`, append
   the batch at that position and acknowledge its jobs. The [row lock](https://www.postgresql.org/docs/19/explicit-locking.html#LOCKING-ROWS)
   serializes batch commits. Keep recipient lookups and network calls outside
   this transaction. Never use the largest [post or job ID](identifiers.md#allocating-local-ids)
   as a checkpoint. Preserve each object's revision order when grouping work.
3. **Wake readers.** On a single host with one process, signal the local
   reader after commit. Across processes, use one [`LISTEN` session](https://www.postgresql.org/docs/19/sql-listen.html)
   per process. Send an empty [`NOTIFY`](https://www.postgresql.org/docs/19/sql-notify.html)
   after committing a batch. A missed wake-up costs latency. The batch
   remains available even if the notification fails.
4. **Read and route.** Each process fetches consecutive batches through its
   SQLx pool. Match subscriptions in memory, load common data once, then
   check viewers in bounded groups. For a popular author, intersect followers
   with the accounts connected here. Send only to eligible local sockets.

The [job queue](jobs.md) assigns a batch to one worker. Every process that
holds client connections needs its own read position. Competing for the
same queue entry would send an update to only one process.

[Migration 0054](../migrations/0054_live_batches.sql) captures inserts and
version changes on `fedis.posts`, including remote creates without a post
event. A deletion keeps the former audience and explicit account IDs, since
[migration 0142](../migrations/0142_live_deletions.sql) also the hashtags of
a public post. People who were only [named](posts.md#names-in-m12-01) in a followers-only
post are among those IDs while they follow the author. The tombstone supplies the
author. The record alone entitles nobody. The reader's current relationships [decide as well](#deletions-in-m11-14a).

Pending rows in `fedis.live_changes` have a null `batch_position`. Since
publication requires only local writes, `fedis.publish_live_batch()` claims
the counter row and stamps up to 64 changes in one transaction without
separate leases. Readers order committed rows by `(batch_position,id)`.
The worker signals `jobs::LIVE_READY` and sends an empty `NOTIFY fedis_live`
after a successful publication.

## Mastodon 5 client contract

Advertise `configuration.urls.streaming` through [instance discovery](https://docs.joinmastodon.org/methods/streaming/#hostname-discovery).
Support both [WebSockets](https://docs.joinmastodon.org/methods/streaming/#websocket)
and [HTTP server-sent events](https://docs.joinmastodon.org/methods/streaming/#http)
with one authorization and routing implementation.

| Transport | Behavior to verify against v5.0.4 |
| --- | --- |
| WebSocket | Connect at `/api/v1/streaming`. Accept an initial stream and later `subscribe` and `unsubscribe` messages. Multiplex subscriptions. Send text frames with a stream array, event name and the event-specific payload. |
| HTTP | Use one stream per request. Send `text/event-stream` with `event` and `data` lines, blank separators and heartbeat comments. Map `only_media` to the corresponding public feed. |

Cover [user, notification, direct, list, hashtag and public streams](https://docs.joinmastodon.org/methods/streaming/#streams),
including local, remote and media variants where supported. Test a post
from one author followed through both a list and home. Preserve both
subscriptions while ignoring a repeated subscription to the same channel.

For example, a WebSocket edit on list 7 has this shape. The status is abbreviated.

```json
{"stream":["list","7"],"event":"status.update","payload":"{\"id\":\"42\",\"content\":\"Edited\"}"}
```

For [status events](https://docs.joinmastodon.org/methods/streaming/#events),
`update` carries a new status and `status.update` an edit. Both encode the
status as a JSON string. A `delete` carries the status ID string. Also compare
notifications, conversations, announcements, filter changes and notification
merges, including events with no payload.

## Authorization and slow readers

- Authenticate the connection and authorize each new subscription. Match
  the [supported token locations](https://docs.joinmastodon.org/methods/streaming/#authorization)
  and redact them from logs. Apply v5.0.4's [scope checks](https://github.com/mastodon/mastodon/blob/v5.0.4/streaming/index.js#L462-L486).
  A token with only `read:statuses` can open `user`. Its feed [excludes
  notifications](https://github.com/mastodon/mastodon/blob/v5.0.4/streaming/index.js#L1057-L1065).
  Verify list ownership, feed settings and [membership permissions](accounts.md#individual-permissions).
- Recheck current access, blocks, mutes, languages and filters before sending.
  Two members of one team can have different rights to a conversation.
  Share encoded bytes only when their complete authorized views match.
  A deletion may reveal an ID only to an eligible recipient of the original.
- Index connections by grant and membership. On [revocation](accounts.md#ownership-and-access-changes),
  invalidate pending output and close the affected streams. Check the grant
  again when draining queued work. Stop sending if access cannot be verified.
- Bound subscriptions, outgoing bytes and write time per connection. Never
  wait for one client while routing to others. On overflow or a [lagged
  receiver](https://docs.rs/tokio/latest/tokio/sync/broadcast/index.html),
  close the affected connection and release its subscriptions.

### Home and list routing in M6-10

Pass each reader update to [`live::Router::route`](../src/live/routing.rs)
in order. Connect with a user token digest and run each returned writer
in its own task. Closing the writer unregisters the connection. A gap
closes every local connection. Use the grant and membership indexes for
known revocations. Writers also poll PostgreSQL every second for changes
made by another process, including while idle.

[Migration 0056](../migrations/0056_live_views.sql) checks home eligibility
without waiting for a home entry. It includes public posts from followed
tags and excludes authors on exclusive lists. List access requires ownership
and an active follow. The router checks each distinct grant and channel
serially. Writers recheck before sending, using the current status projection
and requiring the event revision to match. Superseded revisions are skipped.
A write already accepted by a transport cannot be recalled.

Allow 16 subscriptions and 32 fixed-size queued references per connection.
Encode at most one status at a time and disconnect above 256 KiB or
after three seconds writing. Disconnect on queue overflow or failed access
checks. An invisible post is skipped. Refresh REST views on reconnect. These
limits are initial bounds pending load tests.

[Mutes](timelines.md#mutes-in-m12-12) count at both checks, too. The stream of somebody whose mute
runs out simply carries the next post. Muting sends nothing. A client removes what it shows
itself.

A list that was deleted has lost its access. Every connection that still follows it
closes with the next event of any kind. Mastodon v5.0.4 keeps such a connection open and silent.
Nobody can subscribe to that list again. A client therefore has to read the list before
it subscribes anew, or each new connection ends the same way.

### Deletions in M11-14a

Clients load most posts over REST, so a deletion does not depend on what a
connection has carried. `fedis.live_removals` decides from the logged change
and from the reader's current relationships which IDs a subscription learns.
The router asks it before queueing and the writer again before sending. During a
slow write it asks every second, and an ID that is no longer due is not sent.

| Stream | Announces |
| --- | --- |
| `user` | Own posts, posts that named the reader as recipient, posts by followed authors who are on no exclusive list and public posts with a followed hashtag |
| `list` | Public, unlisted and followers-only posts by its members |

The former audience must have included the reader. Followers-only and direct
posts also need the member's [permission](accounts.md#individual-permissions).
A block in either direction and a suspended author suppress the event. A mute does not, because
the post can still be open. The end
of a boost needs the same of both the person who shared the post and its author.
When an original goes, its own ID comes first if the reader is due it, then one
event for each boost by the reader or by an author this stream shows. The
boosts stay in the table, so nothing about them needs to be logged. If the log
no longer holds a change, the connection closes and the client reads again.

The same steps through the services of Mastodon v5.0.4, observed on its Redis
channels on 2026-12-24, went to the same readers with these differences.

| Case | Mastodon v5.0.4 | Fedis |
| --- | --- | --- |
| A post that is in home only through a hashtag | Not announced | Announced |
| The author of an original has also shared it | Original only | Both IDs |
| A direct post to a follower | Twice | Once |
| A post that is not in the stored feed, such as a reply that home leaves out | Not announced | Announced to followers |

The last row follows from `remove_from_feed` in v5.0.4's `app/lib/feed_manager.rb`.

With 7,500 followed accounts that had all shared one post, the check took 48 ms
on PostgreSQL 19. It took 5 ms with 300 followed accounts and 10,000 boosts and
less than 1 ms without boosts.

### WebSockets in M6-11

[`GET /api/v1/streaming`](../src/live/transport.rs) starts one shared
reader lazily before accepting the first socket. Use exactly one credential
location from Mastodon v5.0.4's `streaming/index.js` (`accountFromRequest`).
Send a bearer Authorization header, an `access_token` query parameter or
the token as the sole WebSocket subprotocol. Fedis negotiates that
subprotocol when supplied. Exclude query strings and both request and
response credential headers from proxy logs. Fedis does not log them.

Connect without a stream or with `?stream=user` or `?stream=list&list=7`.
Both require `read` or `read:statuses`. Only the list owner may subscribe.
Send text such as `{"type":"subscribe","stream":"list","list":"7"}` or
`{"type":"unsubscribe","stream":"user"}`. Commands have a 4 KiB limit.
Invalid or unauthorized commands disconnect the socket. Every 30 seconds the
server sends a ping, as v5.0.4 does, so that no proxy ends a quiet connection.
A client that has sent nothing since the previous ping is disconnected. See also [notification streams](#notification-streams-in-m8-11).

### Server-sent events in M6-12

Instance discovery returns `configuration.urls.streaming` as
`wss://<bound domain>`. Route WebSocket upgrades and HTTPS event streams
to the same listener behind TLS. Disable proxy buffering on streaming
routes. For HTTP, use the same host and request `GET /api/v1/streaming/user`
or `GET /api/v1/streaming/list?list=7`. Supply a bearer header or
`access_token`. The path selects the only subscription for that request.
Scopes, ownership and event payloads match WebSocket delivery.

Each `text/event-stream` record contains an `event` name and a `data` line
with the status JSON or deleted ID, then a blank line. Idle connections
receive a heartbeat comment every 15 seconds. The writer waits for the
HTTP body to consume each event under the same deadline and permission
checks as a socket write. A canceled event is discarded. Disconnecting
or shutting down ends the writer and releases the subscription.

### Notification streams in M8-11

Subscribe to `user:notification` over WebSocket or request
`GET /api/v1/streaming/user/notification` over HTTP with `read` or
`read:notifications`. The same events appear on `user` when the grant
also authorizes status reads. Lists carry only status events.

[Migration 0086](../migrations/0086_live_notifications.sql) records the
recipient and inbox ID on an unfiltered insert. The existing worker batches
committed changes. A `notification` carries the member's current individual
REST representation. Completing an acceptance records one
`notifications_merged` with payload `1`, as in Mastodon's
`UnfilterNotificationsWorker`. Require at least one still-visible merged
row. Neither filtered inserts nor individual rows from a merge are replayed.
Both checks run at routing and delivery. Decisions retain links to merged
rows until the rows are deleted. Merges already underway during upgrade can
only track rows unfiltered after migration.

## Recovering from a gap

Commit `LISTEN` before reading the initial log position and accepting clients.
Read again on a timer and after a [listener reconnect](https://docs.rs/sqlx/latest/sqlx/postgres/struct.PgListener.html#method.try_recv).
Drain available batches before sleeping. Keep the log bounded by age and
bytes. If a reader has fallen behind the retained range, close its affected
streams and resume at the current position. A slow reader cannot extend
retention indefinitely.

Each streaming process starts one [`live::Reader`](../src/live.rs) with
a dedicated listener slot and at least one other pool slot. Call `next`
after handling each batch. It checks the next position and head together,
waiting up to one second for a signal only at the tail. A missing next
batch below the head returns `ReconnectAndResync` and advances to the
head. Disconnect all local subscribers on that signal or before replacing
the reader. On query errors retry with the same reader and back off.

[Migration 0055](../migrations/0055_live_readers.sql) prunes whole batches
on worker publication attempts, including idle polls. Keep up to five
minutes and 4 MiB of logical changes. Charge 128 bytes per change plus
text bytes and eight bytes per former recipient, independent of compression.
Indexes and physical database space are outside this budget. A single
oversized batch expires immediately. Pending work is exempt.

Clients can reconnect to any process. Refresh the relevant REST timelines,
notifications or conversations. Reconcile the recent visible window too.
Fetching only newer IDs misses edits and deletions. Internal log positions
are private to Fedis. Clients have no guaranteed replay cursor.

## WebSocket experiment

The [Rust probe](experiments/streaming.rs) opened 200,000 real WebSockets
split evenly between two Axum processes. Both receive the same three
synthetic 1 KiB public updates. The publisher waits for every client before
starting the next update. It omits the second wake-up to exercise a one-second
polling fallback. Each client checks the exact frame and its order.

Run the [script](experiments/streaming.sh) on x86-64 Linux with Docker,
Rust and the `x86_64-unknown-linux-musl` target. It builds in a temporary
directory. The default is one run with 10,000 clients.

```sh
bash docs/experiments/streaming.sh 200000 3
```

All three runs delivered all three updates to every connection. Times start
before the database write and end when the client reads the frame. Values
are medians of the three runs, rounded to milliseconds.

| Update | Median client | 95th percentile | Last client |
| --- | ---: | ---: | ---: |
| First, signaled | 145 ms | 271 ms | 285 ms |
| Second, timer only | 852 ms | 962 ms | 975 ms |
| Third, signaled | 136 ms | 262 ms | 276 ms |

The two servers used four PostgreSQL sessions in total, one listener and
one reader each. The publisher used a fifth. Combined server RSS was
811 MiB before the first update and 1,031 MiB after delivery. Median peak
memory for the entire container, including clients and database, was 3.80 GiB.

In a separate database check, eight writers attempted 500 batches each
and rolled back every fifth attempt. The remaining 3,200 positions were
contiguous. A reader checked 500 snapshots during the run. In each one,
the counter matched both the row count and the last visible position.

The test ran on loopback with PostgreSQL 19.0, six CPUs and a 10 GiB
container limit. It measured shared broadcast with one writer. It excluded
TLS, authentication, personalized feeds, server-sent events and sustained
traffic. Before sizing a deployment, measure those costs, slow clients,
revocation during delivery and reconnect bursts. Track contention on the
batch counter and the cost of each process reading unrelated changes as
the number of hosts grows.
