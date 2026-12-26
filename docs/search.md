# Search

## Decision

Use PostgreSQL 19 for accounts, hashtags and posts. Maintain
one search document per eligible post. Give public search a partial GIN
index and use the account's existing relationships for personal search.
This keeps [both deployment sizes](architecture.md#deployment) on the same
backend without a separate search service.

## What a reader can find

For post searches, require an authenticated account. Follow the
[Mastodon v5.0.4 eligibility rules](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/concerns/status/search_concern.rb#L6-L24).

| Scope | Candidate posts |
| --- | --- |
| `in:public` | Public posts, including replies, whose author opted in with `indexable`. Exclude unlisted posts and boost wrappers. |
| `in:library` | Posts the acting account authored, was actively mentioned in, favourited, boosted, bookmarked or voted on. |
| Neither specified | Union of the two sets, with each original returned once. |

An eligible post must also pass the [current read policy](posts.md#who-can-read-a-post).
For example, Jo bookmarks a followers-only post. It appears in Jo's library
until Jo unfollows the author, unless Jo still has access through explicit
addressing. Following alone never adds a post to the library. A
[silent recipient](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/mention.rb#L23-L24)
can read a post without being [actively mentioned](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/status.rb#L101-L107).

Apply [membership permissions](accounts.md#individual-permissions), account
restrictions, blocks, domain policy, [mutes](#explicit-resolution-in-m8-05) and deletions before pagination.
Two team members searching as the same account can see different results.
Require direct-message access for `limited` and `direct`, even when the team
authored the post. Check access again when loading results if that happens
in a later statement. Never expose unfiltered totals or snippets. Keep
personal responses out of shared caches and redact queries from logs.

### Library pages in M8-03

Migration 0078 adds `fedis.search_page(digest, scope, words, amount, skipped)`
for user tokens with `read`. Scope is `library`, `public` or `both`. A member
needs `manage_interactions` to qualify through favourites, bookmarks, boosts
or votes, consistent with the visibility of saved lists and ballot choices.
Authorship and active mentions remain independent. Check `visible_posts`
before applying offset and limit, then hydrate through `status_batch` in
the same statement. Return no total, vectors or reasons for inclusion.

This database entry point matches plain words or allows an empty library
query. The API uses the separate [typed search function](#combined-search-in-m8-06).

## Storage and changes

Build a [`tsvector`](https://www.postgresql.org/docs/19/textsearch-controls.html)
from the current content warning, plain-text body, poll options and
[attachment descriptions](media.md#from-upload-to-post), matching the
[reference fields](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/concerns/status/search_concern.rb#L26-L47).
Exclude earlier revisions, boost wrappers and embedded copies of other posts.
Keep the vector only when the post qualifies for public search or at least
one local library. Treat it as sensitive data, including in backups.

```sql
CREATE TABLE post_search (
    post_id bigint PRIMARY KEY REFERENCES posts(id) ON DELETE CASCADE,
    public_entry boolean NOT NULL,
    terms tsvector NOT NULL,
    oversized boolean NOT NULL CHECK (NOT oversized OR NOT public_entry)
);
CREATE INDEX public_search_terms ON post_search USING gin (terms) WHERE public_entry;
```

- **Public search.** Include `public_entry` in the SQL predicate so the
  [partial index](https://www.postgresql.org/docs/19/indexes-partial.html)
  is usable. Always join the live post and author to verify audience and
  consent. Default missing [remote consent](https://github.com/mastodon/mastodon/blob/v5.0.4/app/services/activitypub/process_account_service.rb#L249-L256)
  to false. Keep `indexable` independent of profile discovery.
- **Personal search.** Find candidate IDs through the author's posts and
  interaction tables indexed by account and post ID. Match their vectors
  by primary key. All bookmarks share the same document. Removing one
  leaves other reasons such as a poll vote intact.
- **Writes.** Update the document on publish or edit in the post
  transaction. Create it on the first qualifying interaction if missing.
  Remove it on deletion. After the last interaction is removed, prune the
  document if no search path still needs it. Serialize updates for a post
  and recheck eligibility under the lock.
- **Account changes.** Apply an opt-out immediately in the read predicate.
  Reconcile the author's documents in bounded [jobs](jobs.md#claiming-and-finishing-work)
  using current consent and content. Opt-in can take time to backfill.
  A stale job must never restore old content or an old permission.

Migration 0077 keeps `fedis.post_search` and the live candidate view
`fedis.public_search` private. The view still needs reader authorization.
`accounts.indexable` defaults to false for all authors. The `search`
queue processes up to 64 posts per lease for migration backfill and each
consent change. Documents over 128 KiB of combined UTF-8 input or beyond
PostgreSQL vector limits retain only an empty vector marked `oversized`
outside the public index. A subsequent smaller edit restores indexing.

## Mastodon client contract

Support [`GET /api/v2/search`](https://docs.joinmastodon.org/methods/search/)
with `q`, optional `type` and the [v5 response arrays](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/rest/search_serializer.rb#L3-L8).
Return up to 20 results per category by default, at most 40. Apply `offset`
only with a type. With no user token, search known accounts and hashtags,
return no statuses and [reject `offset` and `resolve=true` with 401](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/api/v2/search_controller.rb#L7-L39).
Require `read:search` or `read` for authorized searches.

- **Accounts.** Prefer exact handles, then prefix matches on names. Include
  [profile text](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/concerns/account/search.rb#L111-L113)
  only for discoverable profiles. Support `following`. Preserve the separate
  permissions for [account search](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/api/v1/accounts/search_controller.rb#L3-L22)
  and [local lookup](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/api/v1/accounts/lookup_controller.rb#L3-L19).
- **Hashtags.** Use normalized exact and prefix matching, prefer exact hits
  on the first page and respect `exclude_unreviewed`. Never derive public
  suggestions or counts from restricted posts.
- **Resolution.** Use WebFinger for a complete remote handle or resolve
  a specific HTTPS URL only with `resolve=true`. Apply the [federation
  request policy](federation.md#request-signatures-and-remote-fetches).
  Check access to any resolved [account, post or collection](https://github.com/mastodon/mastodon/blob/v5.0.4/app/services/resolve_url_service.rb#L24-L34).
  A readable URL can identify a post outside the search index.
- **Statuses.** Filter by `account_id`, merge eligible matches, deduplicate
  and [order by descending ID](https://github.com/mastodon/mastodon/blob/v5.0.4/app/services/statuses_search_service.rb#L31-L39).
  The reference [converts `min_id` and `max_id` to times](https://github.com/mastodon/mastodon/blob/v5.0.4/app/services/statuses_search_service.rb#L48-L66).
  Decode Fedis IDs with [our layout](identifiers.md#allocating-local-ids).
  Test posts within the same millisecond and late imports separately.

### Local directory in M8-04

`GET /api/v1/accounts/lookup?acct=…` accepts anonymous requests and checks
`read:accounts` or `read` on supplied tokens. `GET /api/v1/accounts/search?q=…`
requires a user with either scope. Both use `fedis.account_page` for local accounts and current cached handles.
Lookup requires an exact handle. Search ranks exact handles before handle
and display name prefixes, then matches within discoverable bios. Ties
use handle and ID. `following=true` requires an active relationship.
Directory results, including resolved accounts in v1 and v2, use the same
public defaults as status authors. The account ID supplies `created_at`,
which for a remote account records when Fedis first stored it. The summary
returns empty strings for `avatar`, `avatar_static`, `header`, `header_static`
and `note`, plus empty `fields` and `emojis` lists. It omits credential
data and does not fetch profile images.

`fedis.tag_page` returns normalized names from live public originals only.
C ordering puts the exact prefix first. A missing `tag_reviews` row means
unreviewed, hidden with `exclude_unreviewed`. A rejection always hides the
tag. Reviews currently require database administration. Neither query
includes suspended authors or accounts blocked in either direction.
Both use the hashtag feed's Unicode fold. The combined response includes tag names and URLs.

### Explicit resolution in M8-05

With federation configured, v1 account search can resolve a full remote
handle or canonical actor HTTPS URL on the first page with `resolve=true`.
Lookup stays local. Use the instance signer, the shared federation transport
and one search slot. The 12-second resolution deadline covers WebFinger,
signed reads and result loading. Failed discovery supplies no remote row.
Actor URLs must match the actor returned by WebFinger.
The address of a page works as well, on this server and on others. A local one
needs no request. A profile then finds the same as its full handle and a post
only itself. Elsewhere the answer names its document by `id`. Fedis reads that
once if it is on the same server and confirms its own `id`.
Since [M12-16](tasks/m12.md#m12-16) the pages here that show somebody from another server count too.
`/@carol@peer.test` finds the same as the handle. `/@carol@peer.test/42` finds our copy of
that post and asks nobody. `fedis.copied_post` compares the author and then applies
the same checks as for the post's own address. Whatever takes longer than the deadline
is not found, like a server that cannot be reached. Clients would repeat a 503.
As in the reference, v2 search with `resolve=true` answers an address only with what it names. Profiles and posts that
mention the address are left out, whether Fedis can resolve it or not.

`search::Resolver::search` provides the single optional account or status
for M8-06. A signed GET can identify a Note or Question by exact object URI.
Only return an existing local copy through `status_batch`, even outside the
index. Fetching never imports content or confers recipient rights. Unknown
posts, collections and pages without an ActivityPub answer are unsupported. Migration 0081 allows `read:search` for resolved status reads.
Migration 0080 checks the active user and scopes again after network I/O.
Since M12-12 a [mute](accounts.md#individual-permissions) hides posts and the hashtags that only
muted people use. As in Mastodon v5.0.4 it hides neither the person nor a post that quotes them.
Whoever enters an address gets there.

### Combined search in M8-06

`src/search/api.rs` shares admission with v1. A local request has two
seconds including pool acquisition and 750 ms per SQL statement.
Migration 0081 binds typed clauses as JSON to `fedis.status_search`.
The first required word or phrase narrows public candidates before union.
Check all clauses, mutes, domain rules and visibility before pagination.
Private overloads of `visible_posts` and `status_batch` accept the search
scope without granting access to general status routes. ID bounds exclude
the entire boundary millisecond using the upper 47 bits, including for
late imports. No user time zone is stored yet, so dates use UTC.
There is no embed index, tag history or collection search. The latter
two arrays are empty. See [the analyzer comparison](compatibility.md#m8-06-status-search).

## Parsing and cost limits

Parse [Mastodon's search syntax](https://docs.joinmastodon.org/user/network/)
into typed clauses in Rust. Bind values through SQLx. Combine required
terms with AND, exclude negated terms and match quoted phrases using
[`plainto_tsquery` and `phraseto_tsquery`](https://www.postgresql.org/docs/19/functions-textsearch.html).
Match `#tags` through tag relations. Translate `from:`, `has:`, `is:`,
`language:` and `before:`, `after:`, `during:` into explicit predicates.
Handle dates in the searching user's time zone, falling back to UTC.
Require a positive term or phrase except for [library and self searches](https://github.com/mastodon/mastodon/blob/v5.0.4/app/lib/search_query_transformer.rb#L41-L48).

Start with PostgreSQL's [`simple` dictionary](https://www.postgresql.org/docs/19/textsearch-dictionaries.html)
and keep word positions. This supports mixed-language posts but misses
inflections. In the fixture `Haus` finds `Häuser` with `german` and misses
it with `simple`. Compare with [Mastodon's analyzers](https://github.com/mastodon/mastodon/blob/v5.0.4/app/chewy/public_statuses_index.rb#L24-L51)
using multilingual posts before adding more indexes. Test accents, German
compounds, CJK text, emoji, URLs and punctuation.

Bound query length, clause count, offsets, concurrent searches and database
time per request. Keep search from consuming all available connections.
Validate documents against [PostgreSQL limits](https://www.postgresql.org/docs/19/textsearch-limitations.html)
before indexing. Track oversized documents without logging their contents.

### Rust query contract

`search::Search::parse` accepts up to 1,024 UTF-8 bytes and 16 clauses
(including scope), a page size of 1–40 and an offset up to 1,000. A positive
tag counts as a term. Allow a single positive scope and recognize self by
`from:me` or the acting account's local handle. Reject unknown filters,
unbalanced double quotes and repeated signs. Dates use YYYY-MM-DD and
compare the local calendar day of publication, excluding the named day
for before and after. Missing or unknown IANA zones use UTC.

Share one `search::Executor` per pool. Admit at most two searches without
waiting, leaving at least one pool slot for other operations. Allow two
seconds including acquisition and set a transaction-local 750 ms statement
timeout. Bind all values and keep database errors out of responses. Keep
parameter logging off on database servers and proxies.

`Executor::ids` appends predicates and pagination to a trusted, already
authorized ID query. Its candidate alias `s` supplies unique bigint IDs,
live public_entry and library flags, terms, published_at, language,
lowercase fully qualified author_handle and a text array of properties.
Use media, image, audio, video, poll, link and embed for `has:`, and
sensitive, reply and quote for `is:`. Missing properties never match.
The fixture exercises this contract only. The production path uses migration 0081 to keep raw tables private.

## PostgreSQL 19 experiment

Run [`bash docs/experiments/search.sh`](experiments/search.sh) with Docker.
Three fresh PostgreSQL 19.0 containers each used two CPUs, 2 GiB of memory
and temporary storage in RAM. Each had one million short synthetic posts
from 10,000 local authors, 80% opted in. The partial GIN index used
**9.11 MiB** against **11.35 MiB** for all posts. The vector table including
its primary key and partial GIN used **132.09 MiB**. The repetitive text
limits how well these sizes predict real storage costs.

The table gives milliseconds for planning and selecting up to 20 IDs.
Each cell is the median of three run medians, with seven warm measurements
per run. `berlin` occurs in 333,333 posts, `kieselregen` in 100 and `nirgends`
in none. The bookmark rows measure a single relationship covering readable
posts outside the public index, using a custom plan.

| Search path | Common | Rare | No match |
| --- | ---: | ---: | ---: |
| Public, no GIN, custom plan | 0.221 | 19.601 | 56.724 |
| Public, partial GIN, automatic plan choice | 0.051 | 19.348 | 81.003 |
| Public, partial GIN, generic plan | 0.051 | 19.652 | 82.496 |
| Public, partial GIN, custom plan | 0.137 | 0.229 | 0.107 |
| 1,000 bookmarks | 0.211 | 0.888 | 0.928 |
| 50,000 bookmarks | 0.360 | 63.678 | 62.724 |

With [automatic planning](https://www.postgresql.org/docs/19/sql-prepare.html),
two runs switched to a generic plan after five executions. The third kept
custom plans. Custom plans used GIN for the rare and absent words and an
ordered scan for the common word. Test [`SET LOCAL`](https://www.postgresql.org/docs/19/sql-set.html)
`plan_cache_mode = force_custom_plan` inside the public text search transaction.
Keep the pool default unchanged. Recheck with the actual SQLx queries.

Separate assertions cover overlapping scopes, stale entries after opt-out
and deletion, an unfollow, a block, a silent recipient, lost team permissions,
removal of a membership and edits. The timing tests omit these full checks,
concurrent writes, response rendering and network costs.

Next, compare the same searches with a running Mastodon v5.0.4 instance
with full-text search enabled. Measure large personal libraries, combined
results, index maintenance, tail latency and impact on publishing under load.
