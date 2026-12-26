# Timeline architecture

## Decision

Keep one copy of each [post](posts.md). For recently active
local accounts, prepare a short list of home timeline IDs in PostgreSQL.
Merge posts from high-reach authors at read time. Both paths use the same
visibility rules. PostgreSQL remains the only required external service.

## What a million followers means

Three different counts determine the work for a new post.

| Work | What determines its cost |
| --- | --- |
| Local home timelines | Eligible, active local accounts that would receive an entry |
| Live updates | Connected clients entitled to see the event |
| Outbound federation | Distinct eligible destination inboxes and retries |

A remote author with a million followers and twelve on Fedis can require
just twelve local home entries. A local author with a million active local
followers can instead be read through the author index. That saves up to
a million home entries per post. Connected readers still need live events.

For eligible follower delivery, group by the exact advertised
[`sharedInbox` URL](https://www.w3.org/TR/activitypub/#shared-inbox-delivery)
and fall back to individual inboxes. Two accounts on one domain can have
different destinations. Preserve explicit addressing for restricted messages.
Changing local timeline strategy never changes the ActivityPub audience.

## From publication to a home page

1. **Commit once.** Save the post and [durable work records](jobs.md#publishing)
   together. The request can return before enumerating followers or contacting a peer.
2. **Prepare ordinary posts.** A worker visits eligible local followers in
   bounded batches. Insert `(account_id, post_id)` into `home_entries` with
   that pair as the primary key. Duplicate retries are harmless. Keep one
   window per account, shared by its team, and trim old entries in batches.
3. **Handle high reach.** Skip per-follower inserts for these authors.
   At read time, intersect the reader's follows with the on-demand authors
   and use the existing `(author_id, id DESC)` index. One batched
   [lateral query](https://www.postgresql.org/docs/19/queries-table-expressions.html#QUERIES-LATERAL)
   can fetch recent IDs from multiple authors.
4. **Merge candidates.** Combine prepared IDs, on-demand authors, the
   account's own posts and eligible followed hashtags. Deduplicate by
   status ID. Apply boost aggregation separately from duplicate removal.
5. **Authorize and fill the page.** Recheck current follows, exclusive lists,
   reply rules, languages, mutes, blocks, [audience](posts.md#who-can-read-a-post)
   and [membership permissions](accounts.md#individual-permissions). Check
   embedded content too. Hydrate allowed posts in batches. A stored entry
   alone cannot confer access.

Use [exclusive ID bounds](identifiers.md#timeline-pagination) on every source.
Read in descending order for `max_id` and `since_id`. For `min_id`, select
the nearest newer visible IDs first and reverse the final page. If filtering
removes candidates, advance an internal cursor past the scanned IDs and
refill in bounded batches. Build client links from returned IDs. Use integer
comparisons throughout.

### Local home batches in M6-02

Migration 0048 processes up to 64 candidates per leased home job and keeps
the newest 256 IDs per account as an initial cache budget. Writers lock
accounts in ID order before insertion and trimming. The per-job cursor
advances over scanned followers, including skipped rows, and disappears
with the job. Neither post IDs nor event IDs indicate completion.

For now an active reader is an unsuspended local account with at least
one active member. Fedis does not track recent home reads yet. Preparation
requires an active follow visible at publication and no block in either
direction. Direct posts also require explicit addressing. Edits reuse
the publication snapshot and post ID. Deletions remove up to 64 entries
per transaction. These local candidates still require read-time permission
checks. Remote ingestion and cold-reader reconstruction need separate work.

### Lock order in M11-04a

A transaction that needs several profiles locks them in `fedis.accounts` in
ID order before anything else. The author's row in `fedis.home_authors`
comes last. Any other order can deadlock with a batch, which then costs a
publisher a 503 or the worker its lease. Migration 0132 adds
`fedis.lock_profiles` for publishing (author, recipients and quoted author),
relationships and reports. The home and notification workers already lock
their readers in this order. The same locks now cover the removal of a deleted
post, which could otherwise cross a rebuild. The [rules for all workers](jobs.md#lock-order-in-m12-11a)
add likes, boosts, votes and deletions. A batch that meets a post which somebody
is changing gives its job back instead of waiting.

[Author counts](#author-counts-in-m11-12c) change when the transaction commits,
so they come after all of these locks.

### Reading the home page in M6-03

`GET /api/v1/timelines/home` requires a user token with `read` or
`read:statuses`. Until M6-04 tracks coverage, every active follow uses
the on-demand path alongside prepared IDs. This includes posts from
before the follow if still readable. Each scan reads up to one
[window](#windows-in-m11-12d) per author (including self) through the live post
index. Database work therefore scales with the number of follows. A union removes overlap
before the batch limit. Only current follows and self qualify, even
when a stale entry points to a public or explicitly addressed post.

Counting SQL statements issued by the application, authentication costs
three queries and checking the page connection costs two. Each scan adds
one `fedis.home_page` query, including authorization and hydration in
the same snapshot. A single batch costs six queries total and eight batches
thirteen. An empty cursor range skips scanning. Since M11-12d a scan checks a
[window](#windows-in-m11-12d) of candidates instead of one per wanted post.

### Windows in M11-12d

Home, lists, public and profile feeds pick their posts from a window of
candidates. `home_page`, `home_original_page`, `list_page` and `feed_page` collect
the next candidates in reading order from their indexes. `fill_page` then keeps
what belongs in the feed and stops at the page limit.

- `readable_posts` applies the [access rules](posts.md#who-can-read-a-post) to the
  whole window at once. It asks for each author and domain only once and builds no
  JSON. `visible_posts` uses it too, so there is one set of rules.
- `wanted_replies` applies the [reply filters](#reply-filters-in-m7-01) of home and
  lists. It looks up the author of a parent before its access. Live events use it
  for a single post.
- Of several boosts of one post the first one stays. Later windows of the same page
  leave out boosts of originals that it already shows.

The first window holds twice as many candidates as the page has posts, but at least
40. Each further one is four times as large, up to 4,096. A page ends after eight
windows, some 20,000 candidates, and starts none after one second. If it has room left
then, its link leads on [behind the last candidate](identifiers.md#timeline-pagination).

Such pages have to be rare, because an empty one stops most clients. Our web client
follows up to five in a row. Elk v1.0.1 and in Mastodon for Android 2.13.8 home and
hashtags take the first one for the end. Lists and the local feed on Android ask for the
same empty page again. The link of a short page takes them past a gap. Only hashtags on
Android ignore it and continue below the last post.

Candidates come from an index, because no window can bridge the gap between two local
posts on a large instance. `posts.local` says where a post comes from. Public posts have
one partial index for each origin.

## Choosing and changing the path

Estimate the number of eligible local entries per post and the author's
posting rate. Compare both against measured batch throughput and acceptable
queue delay. A single burst can exceed the budget even for an infrequent
author. Also track the number of on-demand authors each reader follows.
The [experiment below](#postgresql-19-experiment) shows why a global follower
threshold alone would miss important costs.

- Switch to on-demand reads before stopping writes. To switch back, resume
  writes and backfill the retained window before dropping the read path.
  Keep both paths during the handover and deduplicate by ID. Use separate
  entry and exit thresholds to prevent frequent switches.
- Rebuild a cold or evicted feed from indexed sources. Fall back to the
  same sources for pages outside the prepared window. Track covered work
  explicitly because a late federated post can have an older ID.
- A follow change can trigger a backfill or cleanup. Recheck eligibility
  immediately on reads. An edit keeps its position. Hide deleted posts and
  dependent boosts immediately, then remove stale entries asynchronously.

### Switching and rebuilding in M6-04

Migration 0050 samples active local follows and the last minute of
non-direct posts at the first worker batch. Active follows bound the
potential writes from above, before membership and block checks.
At 1,024 readers per post or 4,096 estimated writes per minute
(readers times posts), switch to indexed reads. Resume preparation
when both measures fall to half those limits or below. In-flight batches
can finish. Deletions and direct addressing keep their bounded workers.
A batch updates the author's row only when the path changes, after writing
its entries. Otherwise it would hold up the author's next post.
Remote imports have no home job and use reader-driven preparation.

These are initial budgets. Five local PostgreSQL 19 runs of
`cargo test --locked --lib home_batches -- --ignored --nocapture`
measured 22.4–23.5 ms (median 23.0 ms) per leased batch of 64 scans
and 60 inserts into empty feeds, including commit, excluding claim.
At 25 ms per batch the burst budget is 400 ms of worker time and
the sustained budget is 1.6 seconds per author per minute. Measure
production queue delay, full-feed trims and concurrent load before tuning.

Each post insertion increments its author's generation in the same
transaction. An active follow with a missing or stale checkpoint reads
from the author index immediately, as does a switched author. Prepared
entries remain candidates throughout. One extra query per request
(seven total for one scan) calls `rebuild_home`. It refreshes one stale
follow, preferring never rebuilt and then least recently rebuilt follows.
It saves the observed generation with up to 256 IDs and trims the
shared window under the same reader lock as the worker. A racing
publication leaves the checkpoint stale. The next request resumes
from committed checkpoints, including after a process restart.

The first omitted ID and subsequent evictions bound the range that
still needs indexed reads. This also covers holes from explicit deletion
of cached rows. A new generation refreshes the window. HTTP 206 signals
that regeneration has more follows to process or the reader lock was
busy. Indexed fallback still fills the page under the M6-03 scan budget.
Normal reads return 200. Frequent posts can keep readers on fallback.

## Boost filters in M7-03

On home, list, public, tag and profile pages, `exclude_reblogs=true`
removes wrappers and persists in pagination links. Otherwise keep the
first authorized boost per original in scan order across the bounded
batches of a single page. The original remains independently eligible.
Another page can show a different boost. Cursor bounds use wrapper IDs.

## Home feed order

The default `activity` order places a boost at the time it was shared,
as in [Mastodon's home feed](https://github.com/mastodon/mastodon/blob/v5.0.4/app/lib/feed_manager.rb#L537-L568).
The Android [post header](https://github.com/mastodon/mastodon-android/blob/v2.13.8/mastodon/src/main/java/org/joinmastodon/android/ui/displayitems/StatusDisplayItem.java#L119-L134)
shows the original publication time. A newly shared older post can
therefore display an earlier time than the next item.

Use `GET /api/v1/timelines/home?home_order=original` to sort by original
publication, or `home_order=activity` to request the default order.
The query overrides the [saved preference](authentication.md#authorized-identity)
for this request and its pagination links. Invalid or repeated values return
400. Start from the first page when changing order. Lists, other timelines,
status details and live delivery are unchanged.

Migration 0130 gives the optional mode a separate author index. Every
source uses the pair (original ID, status ID) before applying limits.
Ordinary posts use their own ID for both. The second ID distinguishes
multiple boosts and the original. Prepared entry coverage still uses
storage IDs. One extra query resolves up to three cursor IDs, including
an undone boost. The usual permission checks run on every batch.
New boosts of old posts can fall below the current refresh boundary.

In this mode only, the home response uses the original's `created_at`
on the wrapper too. This keeps the [Android home cache](https://github.com/mastodon/mastodon-android/blob/v2.13.8/mastodon/src/main/java/org/joinmastodon/android/api/CacheController.java#L76-L152)
in display order. Fetch the wrapper by ID to read its actual sharing time.

## Other timelines and Mastodon compatibility

Mastodon v5.0.4 [batches distribution](https://github.com/mastodon/mastodon/blob/v5.0.4/app/services/fan_out_on_write_service.rb#L101-L117)
to [recently active local followers](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/concerns/account/interactions.rb#L216-L221).
Its [feed manager](https://github.com/mastodon/mastodon/blob/v5.0.4/app/lib/feed_manager.rb#L5-L13)
keeps 800 items. Fedis uses that figure only for the experiment.

- **Home.** Support the [v5 filters](https://docs.joinmastodon.org/methods/timelines/#home)
  `exclude_direct`, `exclude_reblogs`, `exclude_quotes` and `exclude_replies`.
  Test pagination links and the `206` response during partial regeneration.
- **Lists.** Query list members with their reply policy. An exclusive list
  can contain posts deliberately excluded from home.
- **Public, local, hashtag and profile feeds.** Query indexed posts or tag
  relations directly. Apply discovery rules and viewer restrictions.
- **Streaming.** Deliver [new posts, edits and deletions](https://docs.joinmastodon.org/methods/streaming/#events)
  to eligible connections independently of home writes. The [streaming
  architecture](streaming.md) describes how to bound buffers and recover after
  a disconnect.

### Public and profile reads

`GET /api/v1/timelines/public` lists public posts from both origins. Use
`local=true` for the local timeline or `remote=true` for remote authors.
Both flags accept `1`, `0`, `true` and `false`. Repeated flags and two
enabled flags return 400. Pagination links retain the active filter.

`GET /api/v1/accounts/{id}/statuses` also includes unlisted posts and
followers-only posts the reader can access. Direct and limited posts
stay off profiles. Missing, suspended and blocked profiles return 404.
Both feeds allow anonymous reads. A supplied token requires `read` or
`read:statuses`. A [window](#windows-in-m11-12d) collects the candidates, then
`status_batch` and `posts::can_read` check access as for individual reads.

Profiles accept `exclude_replies`, `only_media`, `exclude_reblogs` and
`exclude_quotes`, the public feeds only the last two. All of them apply before the
window, so any number of other posts can lie between two matches. Posts from
suspended domains and boosts of posts the reader cannot see drop out of the window.
An empty page has links only while more than a page can check lies ahead, or while the
[search in a remote outbox](federation.md#remote-profile-views) can go on.

`exclude_replies` follows Mastodon and differs from the one for
[home](#reply-filters-in-m7-01). A reply stays among the posts if it continues
a thread of the same author from its beginning. A reply to somebody else, to an
unknown post or to one's own boost leaves with everything that continues it.
`posts.answers_others` keeps this answer, so deleting a post does not move the
rest of its thread. `join_thread` takes later posts along when a peer delivers
the beginning last. `posts.has_media` says whether the current revision has
files. Both columns are NULL or false for no and have a partial index each.

### Author counts in M11-12c

A local account shows its active followers, its active follows and its live public
posts, boosts included. `fedis.account_counts` keeps these three totals, as Mastodon does
in `account_stats`. An index that answers the count alone still took 14.5 ms for an
account with 100,000 of each, right after a `VACUUM`. A remote account has no row,
because only its own server knows the totals. A missing row means zero.

`count_status` and `count_follow` are deferred constraint triggers. They add the change
when the transaction commits and lock both ends of a follow in ID order. An immediate
trigger would let a reply hold the author's row while it waits for its parent, and
deleting that parent needs the row too. A transaction that answers with a status after
publishing or boosting runs `SET CONSTRAINTS fedis.count_status IMMEDIATE` first, or the
answer would miss its own post.

Every change to one account updates the same row, so change many follows or posts of an
account in several transactions. Deleting 99,000 follows at once took 39 seconds
instead of 1.2. Fedis itself changes one at a time.

`status_batch` builds the card of each author once for a page, however many posts,
boosted originals and quotes show it.

### Account lists in M6-06

An account owns its lists. Use a user token with `write` and the
`manage_follows` membership permission to create a list with
`POST /api/v1/lists` (`title`, optional `exclusive`, optional
`replies_policy` defaulting to `list`). Policy values are `list`,
`followed` and `none`. Add or remove up to 64
accounts with POST or DELETE on `/api/v1/lists/{id}/accounts` using
`account_ids[]` form fields or a JSON `account_ids` array of decimal
strings. Additions require active follows. Unfollowing removes membership
even if the owner later follows the same author again.

`GET /api/v1/timelines/list/{id}` requires `read` or `read:statuses` for
the owning account. Other accounts see 404. Each batch checks membership
and follows again. Public, unlisted and followers-only posts go through
the same access checks as individual reads. Direct and limited posts stay
off lists. Membership in any exclusive list removes that author's posts
from both prepared and pulled home candidates before pagination. It leaves
other lists, profile reads and public discovery unchanged.

### Reading lists in M10-08

Use a user token with `read` for all three collections. `GET /api/v1/lists`
returns the acting account's lists. `GET /api/v1/accounts/{id}/lists`
restricts that result to lists containing the specified account.
`GET /api/v1/lists/{id}/accounts` returns public account cards and gives
404 for a missing or foreign list. Both membership views require an active
follow and a profile visible to the reader.

Follow the [pagination links](identifiers.md#timeline-pagination) by list
ID for lists and account ID for members. The default is 20. On the members
route only, larger positive limits such as Elk's `limit=1000` are capped
at 40. Clients that only read the first page can miss entries.

### One list in M12-17

`GET /api/v1/lists/{id}` returns one list with `id`, `title`, `exclusive` and
`replies_policy` and needs `read`. `PUT` changes only the settings it names, in a form or
as JSON, and returns the list. `DELETE` returns `{}`. Both need `write` and the
`manage_follows` permission. Titles have at most 100 characters. A missing list
and one of somebody else both give 404.

- `fedis.edit_list` in [migration 0156](../migrations/0156_edit_lists.sql) checks token, permission and
  owner in the same statement as the change. `GET` uses `fedis.account_lists`.
- Every reading of home and of the list checks `exclusive` and the reply rule. A change
  therefore applies to older posts as well, in both directions.
- Deleting a list deletes its members with it. The follows stay, and the posts of an
  exclusive list return to home.
- A deleted list [ends the connections](streaming.md#home-and-list-routing-in-m6-10) that follow it.

[The comparison](compatibility.md#m12-17-single-lists) lists the differences from v5.0.4.

### Reply filters in M7-01

Home keeps the reader's own replies, replies that address or
[name](posts.md#names-in-m12-01) the reader and
replies to readable posts by the reader or an active follow. Home accepts
`exclude_replies=true` or `1` to hide all replies, including unresolved ones.
List policy `none` hides every reply. Policies `list` and `followed` require
a readable parent by a list member or an active follow respectively.
Live home and list events use the same default filters. Individual status
reads remain independent of timeline policy.

### Mutes in M12-12

`fedis.muted_posts` names the posts that a reader does not see because of a
[mute](accounts.md#individual-permissions). Pages, live events and threads all ask it.
One's own posts always stay.

| Place | Missing |
| --- | --- |
| Home and lists, also live | Posts and boosts by a muted person, boosts of their posts and everything that names them |
| Public and hashtag pages | Posts and boosts by a muted person and boosts of their posts |
| Profiles | Boosts of their posts. Their own profile shows everything |
| Context of a post | Their answers, but not what others wrote below |

A block goes further, because all posts of that person are out of reach. Since
[migration 0153](../migrations/0153_blocked_names.sql) home and lists also leave out what names
somebody the reader has blocked.

A post that quotes a muted person stays. Its `quote.state` is `muted_account`, with the
quoted post, so that a client can fold it. Numbers on posts count everybody. If the first boost
of a post is missing, the next one takes its place.

`home_page`, `home_original_page` and `list_page` skip muted authors before they fill a
[window](#windows-in-m11-12d), so a page is full however much such a person writes. On public
pages they take up places in the window like blocked people.

On PostgreSQL 19 with 800 posts and 100 followed authors a page of 20 posts takes about 4 %
longer than before. It makes no difference whether the reader has no mutes or 1,000 of
them and 50 muted conversations.

### Hashtag feeds in M6-07

Use `GET /api/v1/timelines/tag/{name}` without the leading hash. The
public timeline's origin filters, pagination and access checks apply.
Even a signed-in follower sees only public matches here.

Migration 0053 backfills `post_tags` and refreshes it in the transaction
that creates, edits or deletes a post. Extract from local source text or
the sanitized remote Note body. Apply Unicode NFKC, case folding and NFC
to both text and queries. A tag has 1–100 alphanumeric characters or
underscores and includes a letter. Repeated forms share one row. This
text subset does not parse ActivityPub tag metadata or decode HTML entities.
Local posts [link](posts.md#links-in-m12-03) the hashtags found here.
Full-text search is separate.

POST to `/api/v1/tags/{name}/follow` or `/api/v1/tags/{name}/unfollow`
with `write`, `write:follows` or `follow` and the account's `manage_follows`
permission. Both operations return the hashtag as described below.
Home reads current public matches for the account's tags, skips exclusive
authors and unions IDs with all other sources before limiting the page.
Following a tag grants no additional access to a post.

### Followed hashtags in M10-09

`GET /api/v1/followed_tags` requires a profile token with `read`,
`read:follows` or `follow`. The normalized name identifies the tag across
profiles and appears percent-encoded in its local URL. Fedis returns an
empty history and `featuring: false` because it does not track those features.

Migration 0111 assigns numeric IDs to follow rows, including existing
rows whose original follow dates are unknown. Use the [pagination
links](identifiers.md#timeline-pagination) to traverse those IDs in
descending order (20 by default, up to 40). Repeating a follow preserves
its position. Unfollowing removes the row and leaves its cursor usable.
A subsequent follow gets a new position.

### One hashtag in M12-16

`GET /api/v1/tags/{name}` returns `id`, `name`, `url` and an empty `history`. Everybody can
ask, also for a hashtag that nobody has used, so the answer says nothing about posts. With a profile
token it adds `following` and `featuring: false`. A token needs `read`, `read:follows` or
`follow`. A name that cannot be a hashtag is 404. Following and unfollowing return the same
fields. `fedis.tag_state` in migration 0155 normalizes the name.

## PostgreSQL 19 experiment

Run the [SQL script](experiments/timelines.sql) in a disposable, empty
PostgreSQL 19 database. Use a fresh database container for each run because
rolling back the tables still generates write-ahead logs.

```sh
psql -X -v ON_ERROR_STOP=1 -v pull_count=10 -f docs/experiments/timelines.sql
```

In six completed runs, inserting one million pairs of `bigint` values into
an empty table with its primary index occupied **72.33 MiB** and took a
median **1.62 seconds**. This measures a single insert statement. It excludes
recipient selection, commit, delivery, cleanup and the rest of the application.

For reads, both accounts followed 500 authors. One saw posts from all 500
in the dataset, the other from only five. The fixture contained one million
posts by 10,000 authors. Each strategy returned the same 20 IDs on each of
the first ten pages.

| ID selection strategy | 500 active authors, p50 / p95 (ms) | 5 active authors, p50 / p95 (ms) |
| --- | ---: | ---: |
| Prepared entries only | 0.010 / 0.018 | 0.009 / 0.016 |
| Prepared plus 10 on-demand authors | 0.091 / 0.165 | 0.044 / 0.079 |
| Join posts to follows on each read | 0.193 / 0.347 | 7.793 / 13.034 |
| Fetch up to 20 IDs per author and merge | 2.816 / 4.652 | 0.285 / 0.508 |

These are medians of four runs with ten on-demand authors. Each run used
100 timed reads per cell after ten warm-ups. Two exploratory runs increased
the on-demand count to 100 and 250. For the reader with 500 active authors,
hybrid p50 rose to 0.584 and 1.358 ms respectively. The direct join took
0.193 and 0.194 ms in those runs.

The test used PostgreSQL 19.0, two CPUs, a 2 GiB container limit, memory-backed
storage and one session. It measured candidate IDs only. The next test needs
concurrent readers and writers, realistic activity skew, access filters,
storage latency, cache rebuilds and sustained write and cleanup costs. Choose
operational thresholds after measuring that workload.
