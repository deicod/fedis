# Identifiers and pagination

## Decision

Use positive PostgreSQL `bigint` keys within each instance. Accounts and
statuses use time-based IDs. Users, memberships, follows, bookmarks and
internal jobs use identity columns. Expose account and status IDs as decimal
strings. Identify federated objects and activities by their full ActivityPub URIs.

## One post on two servers

| Identifier | Origin server | Receiving server |
| --- | --- | --- |
| Mastodon API `id` | `"117823950028800001"` | `"117823950028801234"` |
| ActivityPub object `id` and REST `uri` | `https://a.example/notes/42` | `https://a.example/notes/42` |

Both servers assign local keys independently. They may even choose the same
number. A different origin can also publish a note ending in `/42`. Keep
the entire [object URI](https://www.w3.org/TR/activitypub/#obj-id) unique
within the posts table. The human-facing URL can differ.

Give each outgoing `Create`, `Update` and `Delete` its own stable HTTPS URI.
Reuse that activity URI across destinations and retries. An edit leaves the
post ID and object URI intact. Deduplicate [inbox activities](https://www.w3.org/TR/activitypub/#inbox)
by activity URI so that a later update to the same object is still processed.

## Allocating local IDs

Use distinct Rust types such as `AccountId(i64)` and `PostId(i64)`. Each key
is unique within its table. Serialize [Mastodon IDs](https://docs.joinmastodon.org/api/guidelines/#id)
as strings without leading zeros. Clients can preserve the full value even
when it exceeds the exact integer range of a JavaScript number.

| Records | Key |
| --- | --- |
| Accounts | Time-based ID using the time the instance first stores the account |
| Statuses | Time-based ID using the publication time accepted at creation or first import |
| Users, [account memberships](accounts.md#memberships), follows, bookmarks and internal jobs | [`bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY`](https://www.postgresql.org/docs/19/ddl-identity-columns.html) |

The [Mastodon v5.0.4 schema](https://github.com/mastodon/mastodon/blob/v5.0.4/db/schema.rb)
uses time-based IDs for accounts and statuses. Its [status import logic](https://github.com/mastodon/mastodon/blob/v5.0.4/lib/mastodon/snowflake.rb#L6-L28)
can place an older post near its original publication time. A plain sequence
would put that post at the top of a timeline sorted by descending ID.

For time-based IDs, use one database sequence per table. All writing processes
share the same PostgreSQL primary. No worker numbers or separate ID service
are needed.

```text
candidate = (unix_milliseconds << 16) | (sequence_value & 65535)
```

Use a positive timestamp that fits in 47 bits. For missing, invalid or future
publication times, use local receipt time for ordering. Store publication and
receipt times separately. Keep the assigned ID fixed through edits.

The suffix gives 65,536 possible values per millisecond per table. A
[sequence](https://www.postgresql.org/docs/19/functions-sequence.html) can
wrap in its low 16 bits even with a slow import. Enforce uniqueness with a
primary key. On a numeric collision, roll back the failed write and retry
with a new suffix under a bounded retry policy. Surface exhaustion explicitly.
Never infer commit order from IDs or use the largest ID as a durable worker
checkpoint.

This design keeps frequently joined keys at [8 bytes](https://www.postgresql.org/docs/19/datatype-numeric.html).
[UUIDv7](https://www.postgresql.org/docs/19/functions-uuid.html) allows
independent allocation but uses [16 bytes](https://www.postgresql.org/docs/19/datatype-uuid.html).
Revisit that choice if an instance needs independent writable databases.

### Account reservations

The operator calls `database::account_ids::reserve` with the verified stable
actor URI and local receipt time in the profile creation transaction.
Only `Created` allows creation. Publish the ID after commit. A rollback
discards the reservation but consumes sequence values.

Keep each committed `fedis.account_ids` row permanently. Profiles reference
this registry, so removing one leaves both the numeric key and actor URI
reserved. Even after retirement, the same URI returns `Existing`. That
result alone conveys no authority to restore a profile.

`fedis.reserve_account_id` tries at most 16 suffixes at the original
millisecond to bound work under contention. Only a primary key collision
retries. After 16 collisions the caller gets `Exhausted`, even if other
suffixes remain free. Other database errors are separate.

## Importing the same object twice

For a verified incoming object, PostgreSQL 19 can [return the existing row](https://www.postgresql.org/docs/19/sql-insert.html)
without rewriting it. This example omits unrelated columns.

```sql
INSERT INTO posts (id, object_uri) VALUES ($1, $2)
ON CONFLICT (object_uri) DO SELECT
RETURNING id, old.id IS NULL AS created;
```

Only a URI match identifies the same object. A conflicting numeric key for
a different URI still raises an error. Process an authorized update separately.

## Timeline pagination

Use exclusive ID bounds and return the selected page in descending order.
For visible IDs `10, 20, 30, 40, 50, 60, 70` and a limit of two, follow
[Mastodon's pagination rules](https://docs.joinmastodon.org/api/guidelines/#pagination).

| Request | Selection | Response |
| --- | --- | --- |
| `max_id=30` | Largest IDs below 30 | `20, 10` |
| `since_id=30` | Largest IDs above 30 | `70, 60` |
| `min_id=30` | Smallest IDs above 30, then reverse | `50, 40` |
| `min_id=30&max_id=50` | IDs strictly between both bounds | `40` |

Compare numbers directly so a deleted cursor still works. A late import below
the cursor will only appear when reading that older range. For [bookmarks](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/api/v1/bookmarks_controller.rb),
page by bookmark ID and put those cursors in the HTTP `Link` header, even
though the response contains statuses.

In Fedis, `pagination::Request::parse` accepts canonical positive decimal
IDs through `i64::MAX` and limits from 1 to 40 (default 20). Reject duplicate
pagination fields. If both lower bounds appear, use the larger ID and
scan ascending because `min_id` requests the nearest newer records.

`Request::page` reads up to eight batches. Sources return unique rows in scan
order, including filtered keys with no payload. Most sources return as many
candidates as the page has posts, and a short batch is their end. Feeds check a
[window](timelines.md#windows-in-m11-12d) of candidates themselves and say whether
more can follow. No batch starts after one second.

`Page::link` omits links on empty pages. Otherwise it starts a fresh older
range below the oldest returned key and a newer range above the newest.
If the budget runs out before the page is full, the link in reading direction
starts behind the last candidate instead, and an empty page has links as well.
Such a link can name a post that the reader may not open. It says nothing else
about it. `Page::lead_on` gives an empty page of a
[remote profile](federation.md#remote-profile-views) links around the oldest status
that was searched.
Pass the trusted endpoint URL with only validated non-pagination filters.

## Verification

Isolated PostgreSQL 19.0 checks covered four connections inserting 4,000
distinct objects with one timestamp, a forced suffix collision, late arrival,
and the pagination cases above before and after deleting ID 30. Four concurrent
imports of one URI returned one local ID and exactly one `created = true`.

Compare late imports and timestamp edge cases against a running Mastodon
instance before claiming compatibility.

## Status reservations

For M4 the [post row](posts.md#local-text-posts-in-m4) itself reserves the
primary key and the unique, case-sensitive full object URI permanently.
Keep both constraints unconditional across deletion. Use a separate status
sequence and try at most 16 candidates at the same accepted millisecond.
Retry only a numeric primary key collision, rolling back the attempt and
rebuilding the local URI for the next candidate. Even if both keys collide,
a new local publish must never return the existing post as a successful
creation. Check the numeric reservation first when classifying a conflict.
Roll back the publish on exhaustion or any other error and distinguish
exhaustion from database failure.

### Worked allocation

At 2026-01-01T00:00:00Z (1767225600000 ms), suffix 1 gives Alice's
`115816896921600001`. If the low bits wrap to 1 for another publish
at that millisecond, suffix 2 on retry gives `115816896921600002`.
The same retry applies after Alice deletes her post.

As a design check for future imports, a note received the next day but
published at 2025-01-01T00:00:00Z (1735689600000 ms) with suffix 1 gets
`113750153625600001`. It sorts below both posts even if its URI is
`https://peer.example/notes/115816896921600001`. Keep that URI fixed
across numeric retries. A repeat of the verified URI finds its reservation,
including any deletion marker. Neither a matching tail nor a URI lookup
grants permission to update or revive a post.
