# Posts and interactions

**Proposal.** Keep local and remote statuses in one `posts` table. A reply
can also quote a post and include media. Represent these features as
relationships so they can coexist. A boost has its own status ID and points
to the original. A favourite is a relationship between an account and a post.

## What goes in a post

| Purpose | Fields | Rule |
| --- | --- | --- |
| Identity | `id`, `author_id`, `object_uri`, `url` | Use a [local status ID](identifiers.md) and a unique federation URI. The profile's account is the author. |
| Time | `published_at`, `received_at`, `edited_at`, `deleted_at` | Preserve the publication time through edits and delayed delivery. |
| Content | `source_text`, `content_html`, `spoiler_text`, `sensitive`, `language` | Keep the current version directly on the row. |
| Access | `audience`, `quote_policy` | Apply the author's rules when reading or interacting with the post. |
| Links | `reply_to_uri`, `boost_of_id` | Resolve the parent URI on each read. |

For a **local post**, keep the published text for [editing](https://docs.joinmastodon.org/methods/statuses/#source)
and render the HTML body on write. For a **remote post**, store the
[sanitized HTML](https://docs.joinmastodon.org/spec/activitypub/#sanitization)
once. Leave the local composition source empty. Derive origin from the author.
Keep viewer-specific data such as quote previews and favourite flags out of
the stored HTML.

## Tracking parameters

By default, Fedis removes known tracking parameters from links in post
text. The [rules](../src/tracking/rules.rs) cover campaign parameters
such as `at_*` and `utm_*` on all sites. Others depend on the host. For
example, `https://youtu.be/abc?si=share&t=42` becomes
`https://youtu.be/abc?t=42`. The `si` rule applies only to YouTube and
Spotify. Parameter names are percent-decoded and matched without regard
to ASCII case. A semicolon can separate multiple fields, so the filter
leaves query fields containing one alone.

Local posts and edits pass input validation before filtering. The cleaned
text becomes the stored source and supplies the HTML for federation.
Fedis also filters visible links on status reads, including older posts,
imported posts, revisions, [sources](#complete-edits-in-m12-08) and link previews. A [link](#links-in-m12-03) changes its
target and its text alike. Reads leave stored content,
signed inbox messages and object identifiers intact.

Set `FEDIS_STRIP_TRACKING_PARAMS=false` or `0` on each `serve` process and
restart it to disable both steps. This cannot restore parameters already
removed from local source text.

## Local text posts in M4

**Decision.** Use the following subset of the proposal. This example shows
Alice's active `posts` row after the [first allocation](identifiers.md#worked-allocation).

```text
id            115816896921600001
author_id     111677748019200001
object_uri    https://one.test/users/alice/statuses/115816896921600001
url           https://one.test/@alice/115816896921600001
published_at  2026-01-01T00:00:00Z
received_at   2026-01-01T00:00:00Z
edited_at     null
deleted_at    null
version       1
source_text   first version
content_html  <p>first version</p>
spoiler_text  ""
sensitive     false
language      null
audience      followers
```

Use the acting local account's permanent `fedis.account_ids` entry for
`author_id` and actor URI. Here the actor is `https://one.test/users/alice`,
reserved as `https://{domain}/users/{handle}` at creation in
[`0008_accounts.sql`](../migrations/0008_accounts.sql). Append
`/statuses/{decimal_id}` to that stored URI once. Use the result for REST
`uri` even after a username change. The `url` is the [page of the
post](web-client.md#addresses). It takes the handle from the same URI, so it
never changes either. Assign both initial times
from the same server instant. Preserve them and the identity fields throughout
the active lifetime of the post.

Require nonblank plain text and explicit visibility. Preserve the source
after [link filtering](#tracking-parameters).
Escape HTML metacharacters in text, convert line breaks to `<br>` and
wrap in `<p>`. For example, `a < b` renders as `<p>a &lt; b</p>`.
[Links](#links-in-m12-03) follow since migration 0146.
Store a plain warning, boolean sensitivity and optional language tag with
the defaults shown above. Reject rich fields. Use the audience table below,
mapping local `private` to `followers`. Store explicit recipients separately
with a unique account per post. The example has none. Do not expose `limited`
as a local visibility input. Take recipients from the text only for a [direct post
without IDs](#recipients-in-m12-02).

### Publishing in M4

`POST /api/v1/statuses` accepts JSON or URL-encoded forms up to 96 KiB.
Supply `status` and `visibility`, optionally `spoiler_text`, `sensitive`
(true or false) and `language`. Unknown fields and unsupported audiences
return 422. With `read` or `read:statuses`, publication and retry return
the current [status](#reading-local-statuses) for the stored ID, rendered
before commit. A token without status read access receives only the
decimal string `id`, even when it supplies an existing idempotency key.

For private and direct posts the Fedis extension `recipient_ids` accepts up
to 64 distinct account IDs as decimal strings (repeat `recipient_ids[]`
in forms). They are silent recipients of a private post and
[visible](#names-in-m12-01) to each other in a direct one. People on other servers
count once their handle is known here. Direct requires somebody, by ID or
[by name](#recipients-in-m12-02).
Self, blocked and suspended recipients are rejected. Public and unlisted
use the corresponding publish permissions. Until a separate private
publish permission exists, private requires manager or owner and
`read_followers_only`. Direct requires both `send_direct` and `read_direct`.

The optional single `Idempotency-Key` accepts up to 255 printable ASCII
bytes excluding commas. The first successful publication wins for one
hour per account. Retries check permission against the stored audience.
Keyed writes remove expired entries in bounded batches. Migration 0029
keeps rendering and the calls to the private insert, event and enqueue
helpers inside one authorized database function. The event also triggers
[federation expansion](federation.md#sending-a-post) when there are
potential recipients.

### Links in M12-03

**Decision.** PostgreSQL turns the text of a local post into HTML in one place,
`fedis.text_html` in [migration 0146](../migrations/0146_post_links.sql). It has the markup
of Mastodon v5.0.4, so clients and other servers treat it alike. REST, history and
federated Notes share the stored result. The runtime can still supply text only.

| In the text | Link |
| --- | --- |
| `http://` or `https://` and a host | The address as written. Everything stays in the text, but clients hide the scheme and what follows after 30 characters. |
| A [recognized hashtag](timelines.md#hashtag-feeds-in-m6-07) | `/tags/{name}` with the normalized name |
| Somebody in [`mentions`](#names-in-m12-01) | Their page, or their actor on another server. Two people with the same name are shown with their server. |

An address ends at a space, quotation mark, angle bracket, backslash or invisible
character. Punctuation at its end and a closing bracket without its counterpart stay
outside. The host needs a dot and a last part that does not start with a digit. There is no
list of valid endings. What looks like a host but is not one stays plain as a whole, so no link leads
elsewhere than its text says. Examples are `https://one.test@evil.test/`,
`https://one.test:99999/` and `http://localhost/`. No other scheme becomes a link.

For example, Alice writes `@bob see https://one.test/a?x=1&y (#News)`. The page then
contains these three links, here without the attributes for new tabs and translation.

```html
<p><span class="h-card"><a href="https://one.test/@bob" class="u-url mention">@<span>bob</span></a></span>
see <a href="https://one.test/a?x=1&amp;y"><span class="invisible">https://</span><span class="">one.test/a?x=1&amp;y</span><span class="invisible"></span></a>
(<a href="https://one.test/tags/news" class="mention hashtag" rel="tag">#<span>News</span></a>)</p>
```

A post links its first 256 matches and addresses of up to 4,096 characters. This keeps
the longest post well below the 1 MiB that Fedis sends and Mastodon accepts. The limit of
5,000 characters, hashtags, mentions and search read the text and never the HTML.

If a handle in a public post is new here, its link appears with the answer of its server,
in the post and in the first delivery.

The upgrade writes older posts and their versions again in the background, the newest
first and about 64 versions per batch and author. The `links` jobs keep a cursor in
`fedis.link_batches` and continue after an interruption. Version, edit time, events and
deliveries stay. Earlier versions link only people whom the post still mentions, because
nothing else was recorded. Readers see the links on their next visit, and other servers
with the next edit.

### Reading local statuses

`GET /api/v1/statuses/{id}` accepts a decimal ID. Omit authorization for
anonymous access to public and unlisted posts. Supplied credentials require
a user token with `read` or `read:statuses`. A missing or hidden post returns
404. Both success and denial use `Cache-Control: no-store`.

Migration 0030 restricts the runtime database role and returns current
reader facts with the post in one snapshot. Keep its visibility filter in
sync with `posts::can_read`, which runs before HTTP serialization. The M4
response includes ID, URI, URL, account ID and username, publication and
edit times, HTML, warning, sensitivity, language and API visibility. Current statuses
also include `favourites_count`, `reblogs_count` and `reblog`. Authenticated
readers with interaction permission receive the account's `reblogged`,
`favourited` and `bookmarked` flags. Omit composition source and silent recipients.

Migration 0107 adds the public author summary and the lists required by
Mastodon for Android to the shared status response, including embedded
statuses. Account creation time comes from the Fedis account ID. The
profile note and image URLs are empty. `emojis` is empty. Migration 0121
includes a remote parent author in `mentions` when the parent is readable
and the reply explicitly mentions that author. [Local people](#names-in-m12-01)
follow since migration 0143. `tags` includes up to 40 [normalized hashtags](timelines.md#hashtag-feeds-in-m6-07)
in name order to bound the number of repeated URLs.

### Editing local text and reading history

`PUT /api/v1/statuses/{id}` takes [the fields of an edit](#complete-edits-in-m12-08)
as JSON or URL-encoded form data up to 96 KiB. Supply a user token for the
author account with `write` or `write:statuses`. Check `edit_public` or
`edit_unlisted` for those audiences. For private and direct posts use the
same permissions as publication. Another account receives 404. Return the
status like a lookup with the same token. A token without status read access
receives only the `id`.

`GET /api/v1/statuses/{id}/history` uses the same authorization as lookup.
Each version includes its start time as `created_at`, rendered content,
warning, sensitivity, language and the current account summary. To bound
a complete history response, M4 accepts up to 64 versions including the
original. Further edits return 422 and leave the full history intact.

### Complete edits in M12-08

**Decision.** An edit names what it changes. An omitted field keeps its value, and an
empty one removes it. Migration 0148 applies all of them to the locked post, so two edits
of different fields both count.

| Field | Omitted | Empty | Limits |
| --- | --- | --- | --- |
| `status` | Text stays | 422 | [Text](#edits-media-and-polls) |
| `spoiler_text` | Warning stays | `""` or null removes it | 500 characters |
| `sensitive` | Stays | `false` or null | |
| `language` | Stays | `""` or null removes it | A language tag |
| `media_ids` | Files stay | `[]` or null removes them | [Files](#edits-media-and-polls), `media_attributes` only together with the list |
| `poll` | Poll and votes stay | null removes both | [Polls](#edits-media-and-polls) |

A form cannot express an empty list or a poll. The warning and `sensitive` do not depend
on each other, as on publication.

The audience, the recipients, the parent, the quoted post and the quote policy never
change. Elk and Mastodon's own clients repeat them, so `visibility`, `in_reply_to_id`,
`quoted_status_id` and `quote_approval_policy` may state what the post already has. Another
value returns 422 instead of a success that changed nothing. Null states nothing. For posts
to followers and private mentions the quote policy does not matter and any value passes.
All other fields return 422.

An edit that changes nothing returns the status without a new version, event or activity.
Repeating an edit after a lost answer is therefore safe, even at the last possible version.
A poll sent again gets a new end and always counts as a change.

`GET /api/v1/statuses/{id}/source` returns `id`, `text` and `spoiler_text` as the author
wrote them, after [link filtering](#tracking-parameters). It needs a user token with `read` or `read:statuses`, a post that this
token can look up and the permission to edit it. A member who can only read the post
receives 403. Everybody else receives 404, unlike in the [reference](compatibility.md#m12-08-edits-and-sources).

### Deleting local text

`DELETE /api/v1/statuses/{id}` uses the author's edit permissions for
the stored audience. It returns the status like a lookup with the same token
just before, with the source as `text` in place of `content`. A token
without status read access receives only the `id`. Files are not kept for another
post. Other accounts and repeated deletes receive 404. The version limit for edits
does not prevent deletion. A retry with an unexpired publication key
for the deleted post receives 403.

Migration 0032 cancels both pending and leased home and notifications
jobs for earlier versions. A worker holding a cancelled lease can no
longer commit or schedule a retry through `finish_job`. New jobs in both
queues reference the deletion version. Future handlers must treat that
version on a deleted row as removal and ignore older versions.

### Version and deletion records

Lock the live row and recheck authority on each mutation. In one transaction
per edit, archive the current content fields (source, HTML, warning,
sensitivity and language) and their start time (`edited_at` or initially
`published_at`) under `post_revisions(post_id, version)` as a composite
primary key. Replace content, advance the version and set `edited_at`.
Keep audience and recipients fixed. Record the event and pending work in
the same transaction. Read history by increasing version, including the
current row last even if timestamps tie. Recheck current access for history.

At 00:01 UTC that day Alice changes just the text. The archive key is
`(115816896921600001, 1)` with the original content above starting at
00:00. Version 2 has source `second version`, HTML `<p>second version</p>`
and `edited_at = 2026-01-01T00:01:00Z`.

At 00:02 deletion leaves only this permanent marker in the same row.

```text
id          115816896921600001
author_id   111677748019200001
object_uri  https://one.test/users/alice/statuses/115816896921600001
version     3
deleted_at  2026-01-01T00:02:00Z
```

Clear all other fields to null, remove revisions and recipients, invalidate
pending publish and edit work and enqueue removal atomically. Keep event
references by ID and version without copying bodies. Workers must check
the marker before applying stale work. No edit, retry or new publish can
restore the post. Only staff can, for a post that
[staff removed](staff-workspace.md#what-a-restored-post-gets-back). Physical expiry of deleted data in backups and retention
of remote replay markers remain open. M4 has no remote ingestion or delivery.

### Expected local checks

These are [compatibility targets](compatibility.md#first-compatibility-matrix)
for the example. See the matrix for current Fedis results.

| Case | Expected result |
| --- | --- |
| C05 | Alice publishes with `private` and retries key `repeat` within one hour. Both responses return `"115816896921600001"` and one post and event commit. Pending Bob, Carol and anonymous readers get 404. |
| C06 | Alice approves Bob. Bob reads `first version` on the existing post. Carol still gets 404. |
| C07 | Alice edits, keeping the ID, URI and `private` visibility. Bob reads `second version` and history shows first then second. Carol gets 404 for history. |
| C08 | Bob unfollows and immediately gets 404 for both reads. Alice deletes and receives the same ID. Her own lookup and history now return 404. |

## Who can read a post

The author can read their own active post. The table gives the initial
audience for everyone else. Apply account restrictions, blocks and the
acting user's [membership permissions](accounts.md#individual-permissions)
before returning any content.

| Stored audience | Mastodon API | Other readers |
| --- | --- | --- |
| `public` | `public` | Anyone. Eligible for public timelines. |
| `unlisted` | `unlisted` | Anyone. Excluded from public timelines. |
| `followers` | `private` | Current followers and explicitly addressed accounts |
| `direct` | `direct` | Explicitly addressed accounts |
| `limited` | `private` | Explicit recipients, including those addressed silently |

Mastodon v5.0.4 [serializes both restricted cases as `private`](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/rest/status_serializer.rb#L64-L73)
but [checks access differently](https://github.com/mastodon/mastodon/blob/v5.0.4/app/policies/status_policy.rb#L5-L39).
For example, following the author alone never grants access to a `limited` post.
For team accounts, check the stored audience before mapping it to the API.
Require direct message access for both `limited` and `direct` content.

Keep explicit recipients in `post_recipients(post_id, account_id, mentioned, granted)`.
`mentioned` distinguishes a visible mention from a silent recipient. Only `granted`
rows give access, a [name in the text](#names-in-m12-01) does not. Resolve
the audience from verified addressing, never from a handle in the body.
Check follows at read time. A timeline entry or a delivery receipt grants
no lasting access. Use the same rule for context, history, embedded posts,
streaming, notifications and [search results](search.md#what-a-reader-can-find).

### Names in M12-01

`@alex` and `@alex@one.test` name a local profile in a new post or an edit. Upper and
lower case count the same, and so do both spellings. The characters around a name and
the bound of 16 per version are those of [remote handles](federation.md#sending-a-post),
counted separately. An address like `https://one.test/@alex` names nobody.

[Migration 0143](../migrations/0143_local_mentions.sql) records a name as a mention if
that profile may read the post at that moment. Everybody else stays plain text without a
mention or [alert](notifications.md#names-in-m12-01).

| Audience | Who becomes a mention |
| --- | --- |
| `public`, `unlisted` | Everybody named |
| `private` | Named followers and named `recipient_ids` |
| `direct` | All recipients, whether named or not |

Authors can name themselves. Blocks in either direction and suspended profiles never
count. For example, Alex follows Jo and Carol does not. Jo's private post `@alex @carol`
mentions Alex only, and Carol gets 404. Alex unfollows and gets 404 as well, because the
name granted nothing. Had Jo added Alex to `recipient_ids`, Alex could still read it.

An edit repeats this. A name that is gone leaves `mentions`, and a recipient keeps
access. The recipients of a direct post always stay visible. Those of direct posts from
before 0143 were promised silence and remain hidden, also after an edit, until the text
names them. Older posts are not read again.

`mentions` lists people with `id`, `username`, `acct` and the address of their
page, or of their actor on another server. Somebody elsewhere counts in a private post
only as a recipient, not as a follower. Reading drops suspended people and everybody who has a block with the author or
the reader. In the text exactly these people become [links](#links-in-m12-03), as far as
they were mentioned when it was written.

### Recipients in M12-02

**Decision.** A new direct post without `recipient_ids` goes to everybody its text names.
Other clients know no other way to address one, and the author has chosen a private
mention. This is the only case in which text grants access. It never applies to other
audiences, to edits or next to `recipient_ids`.

Each name must belong to exactly one account, `@alex` on this server and
`@bob@peer.test` on another. Otherwise the whole request returns 422 and nothing is
sent, because a person left out in silence would be worse than an error. That includes
anything that merely looks like a name, such as `@bob@peer`, `@7pm` or `@bob@peer.test/`.
Mail addresses and the addresses of pages do not. A post names at most 16 people, and
its author does not count as a recipient. The `error` of the answer tells the reader what
to change. A block or a suspension gives a plain 422 as with IDs.

If a handle is new here, Fedis asks its server after checking permissions and the
idempotency key. It has eight seconds for all of them and stops at the first failure.
The person must be found under the handle as written, so an alias returns 422.

For example, Jo writes `@alex @bob@peer.test lunch?` in Elk. Alex and Bob can read it and
see each other. Jo changes the text to `@carol lunch at one?`. Alex and Bob keep it, and
Carol gets 404. [Migration 0144](../migrations/0144_remote_private_mentions.sql) holds the
rules, and [federation](federation.md#private-recipients-in-m12-02) describes the delivery.

### Names in remote posts in M12-02a

A post from another server names people with Mention tags. `mentions` lists those that
are known here, up to 16 per version, so a client can answer everybody. The entries and
the rules for blocks and suspension are those of local posts. Fedis asks no server about
the others. They appear as soon as somebody here has found them.

The link of a tag decides who is meant, not the name beside it. A tag grants nothing and
alerts nobody. For example, Bob on another server writes to Alex and tags Carol as well.
Alex sees both names and can answer both. Carol gets 404 for Bob's post, because he did
not address her.

[Federation](federation.md#names-and-edits-in-m12-02a) describes edits. Posts from before
[migration 0145](../migrations/0145_remote_post_mentions.sql) get their names with the
next edit.

## Replies, quotes and boosts

- **Reply.** Link to the immediate parent. Resolve late parents by URI.
  Traverse ancestors and descendants with limits on depth and result count,
  detect cycles and check each post separately. Deleting a parent leaves
  independently visible replies intact.
- **Quote.** Store one `post_quotes` row per quoting post with the target
  URI, optional resolved ID, authorization URI and [state](https://docs.joinmastodon.org/entities/Quote/#state).
  Check quote policy and visibility when creating it. On ordinary reads,
  embed the target only after acceptance and a fresh access check. Derive
  viewer-specific states separately. Revocation removes the embedded post
  while preserving the quoting author's commentary.
- **Boost.** Use the `Announce` URI for the wrapper. Resolve a boost of a
  boost to the original. Authorize the wrapper and target separately. Keep
  the target body in one place. Undo retires the wrapper, allowing a later
  boost with a new ID.
- **Favourite.** Enforce uniqueness on `(account_id, post_id)`. Use a separate
  favourite ID for pagination. Count interactions separately from post edits.

### Local quotes in M7-04

These are Fedis extensions. In a status POST, set `quoted_status_id` to
the decimal ID of a readable local text post. A quote can have a different
audience from its target. Set `quote_policy` on publication to control
quotes **of the new post**. The default `manual` creates pending requests,
`public` immediately accepts requests from eligible readers and `nobody`
rejects creation with 422. A missing row in `quote_policies` means manual.
Authors [quote themselves](#who-may-quote-in-m12-05a) at any time.
The reference in `post_quotes` is immutable through text edits.

For [Elk drafts](compatibility.md#m10-06-elk-text-drafts), JSON and form
creates also accept Mastodon's `quote_approval_policy`. `nobody` disables
quotes. `public` permits automatic approval on public and unlisted posts.
For private and direct posts this field always resolves to `nobody`, as
Elk can send `public` even after selecting followers only. This never
changes the audience. Using only `quote_policy` retains Fedis semantics.
If both fields appear, their values must match. Null, conflicting or
unsupported policies return 422 before idempotency lookup. In particular,
Fedis cannot represent the Mastodon `followers` quote policy.

The target author can POST to
`/api/v1/statuses/{quoting_id}/quote/{action}` with `approve` or `deny`
for a pending request, or `revoke` for an accepted one. Require read and
write status scopes, current access to both posts and edit permission on
the target. Denial and revocation are final. The response gives the new
state, `accepted`, `rejected` or `revoked`. Only accepted requests have a local
authorization URI.

Status reads, including boosts and live events, return `quote.state` and
`quote.quoted_status` for a quoting post. Embed one level of current
content only when accepted and readable. Otherwise the embedded value
is null and an inaccessible accepted target appears as `unauthorized`.
A quoted post by a [muted](timelines.md#mutes-in-m12-12) person comes along with the state `muted_account`.
Only [whoever decides](#requests-and-decisions-in-m12-05a) sees the target earlier.
History applies the same decision to every revision. No preview is saved
with an edit. On history, `exclude_quotes=true` suppresses the quote field's
value while retaining all revisions. On home, list, public, tag and profile
pages it filters out quoting posts and their boosts across pagination.
Decisions take effect on subsequent reads. A state change on public or
unlisted local commentary queues an Update to refresh eligible copies
without adding a revision to the text history.

### Remote quote requests in M7-06

For a public or unlisted post, `quoted_status_id` can also name an imported public
or unlisted Note whose author [allows quotes](#who-may-quote-in-m12-05a). Publication queues a signed QuoteRequest to the author's personal
inbox with the commentary as an inline Note. The request URI is the
commentary URI plus `/quote-request`. Each post has one immutable target
and one request. A delivery failure leaves the quote pending.

Only a direct, verified inbox response from the target author can decide
it. `fedis.record_quote_response(work)` matches the embedded request ID,
local actor, target and instrument URI. Accept requires a same-origin
authorization URI in `result`. Reject ends the request. A signed Delete
must identify that QuoteAuthorization, its author and both post URIs.
If Delete arrives first, remember the proof for this post so a delayed
Accept cannot embed the withdrawn quote. All views use the same local
read checks above. Deleting the commentary queues a Tombstone to the
request destination even when the target author never followed the writer.

In the other direction, the worker accepts a signed QuoteRequest for a
local public or unlisted post. Check the inline Note or fetch its URI
from the requester's origin. Require the requesting author, a public or
unlisted audience and the same quoted URI. The target's policy determines
automatic approval, manual review or rejection. Send Accept or Reject to
the requester's inbox. A live authorization can be read under
`/users/{name}/statuses/{id}/quotes/{quoting_id}` using the usual signed
read checks. Revocation withdraws the proof and sends a Delete for that
authorization to the requester and known copies.

### Who may quote in M12-05a

Every status has [`quote_approval`](https://docs.joinmastodon.org/entities/QuoteApproval/) as in
Mastodon v5.0.4. `automatic` and `manual` name groups, and `current_user` says what
happens if this reader quotes the post. A boost answers for its original.

| Post | `automatic` | `manual` | Author | Other readers | Visitor |
| --- | --- | --- | --- | --- | --- |
| Public or unlisted, policy `public` | `public` | | `automatic` | `automatic` | `denied` |
| Public or unlisted, policy `manual` | | `public` | `automatic` | `manual` | `denied` |
| Public or unlisted, policy `nobody` | | | `automatic` | `denied` | `denied` |
| For followers | | | `automatic` | `denied` | not visible |
| Private mention | | | `denied` | `denied` | not visible |

Publication follows the same answer. `denied` returns 422. Authors quote themselves
without a request, also with the policy `nobody`. Until [migration 0147](../migrations/0147_quote_decisions.sql)
they had to approve themselves, and followers could ask to quote a post for followers.
Quotes from that time keep their state.

For a remote post the author's `interactionPolicy.canQuote` decides. Fedis keeps it in
`incoming_notes.quoting` with every version. It knows everybody, the followers of the
author and the people the author follows. Anybody else counts as `unsupported_policy`, and
the answer is then `unknown`. Such a quote is possible and waits for the author. A post
without a policy allows none. That includes posts from before the migration until
their next edit.

### Requests and decisions in M12-05a

A pending quote alerts the author with a `quote` notification, whether the request comes
from here or from another server. Its status is the quoting post. The approval brings no
second alert, and a refusal, a withdrawal or the end of either post removes it. Without
access to the quoting post there is no alert and nothing to decide.

Only somebody who can decide learns which post a pending quote is about. For a member of
the author's profile with edit permission on the quoted post, `quote` contains that post
and what the member can do now, wherever the status appears.

```json
{"state": "pending", "quoted_status": {"id": "42"}, "decisions": ["approve", "deny"]}
```

`decisions` is a Fedis extension. Its values are the actions of
`/api/v1/statuses/{quoting_id}/quote/{action}`, and an accepted quote has `["revoke"]`.
Everybody else gets `{"state": "pending", "quoted_status": null}`, including the quoting
author, visitors and members without that permission. This holds as well if the quoted
post is on the same page. Other clients show a request as a quote that is pending.

Fedis has no list of the requests for a post, no way to change the policy later and no
`/quotes` routes of the reference yet.

### Boosts in M7-03

Use an empty `POST /api/v1/statuses/{id}/reblog` or `/unreblog` with
the same scopes and interaction permission as favourites. Creation also
requires publication permission for the original's audience. Only public
and unlisted statuses qualify. Wrappers inherit that audience. Reject
options to avoid widening a requested visibility. Boosts federate as
[Announce](federation.md#reactions-in-m7-05a) and never enter Note delivery.

Creation returns the live wrapper. Its `reblog` contains the current
original, with its own interaction flags. Undo returns the original.
Count live boosts visible to the reader. A block or suspension on either
author hides the wrapper. Target deletion hides wrappers on reads and
live updates without synchronously rewriting an unbounded set of rows.

### Favourites and bookmarks in M7-02

Use `POST /api/v1/statuses/{id}/{action}` with `favourite`, `unfavourite`,
`bookmark` or `unbookmark`. A user token needs `write` and either `read` or
`read:statuses` to return the updated status. Mutations need
`manage_interactions` and a readable target, including on undo. Repeated
adds keep the original relationship ID. Adding after undo gets a new ID.

`GET /api/v1/favourites` and `GET /api/v1/bookmarks` require `read` and
[page by relationship ID](identifiers.md#timeline-pagination). Members
without interaction permission see empty lists. Each read checks the
current audience, even for an older saved relationship. Losing access hides
the post without removing the row. Favourite counts reflect stored
relationships across accounts. Neither action edits the post. Favourites on
remote Notes send [Like](federation.md#reactions-in-m7-05a). Bookmarks and
favourites on wrappers stay local.

### Reply context in M7-01

A local publication accepts a decimal string `in_reply_to_id`. The token
needs status read and write scopes, and the parent must be readable at
publication. The reply has its own audience. Migration 0057 stores the
parent URI, including unresolved HTTPS `inReplyTo` values from new remote
Creates. No fetch is triggered. Local Notes send the link for public
or unlisted parents and in [private conversations](federation.md#private-recipients-in-m12-02). Edits preserve the relationship. Deletion clears the
link. The tombstone keeps whether the post answered somebody else, which
[profiles](timelines.md#public-and-profile-reads) need for the rest of a thread.

Status reads expose `in_reply_to_id` and `in_reply_to_account_id` only for
readable parents. `GET /api/v1/statuses/{id}/context` requires access to the
root and returns oldest ancestor first and descendants breadth first. Each
direction stops at 16 levels. Descendants have a total budget of 64
candidates, including hidden posts. Traversal stops at inaccessible nodes
and excludes duplicates and the root. A visible child still has its own
status and context after parent deletion. Answers by [muted](timelines.md#mutes-in-m12-12)
people are missing, but the traversal continues below them. `fedis.thread` marks them as
`muted`, so that `lookup` in `src/statuses.rs` can put the rest in its place.

## Edits, media and polls

On edit, lock the post, archive the previous version in `post_revisions` and
update the current row in one transaction. Preserve text, warning, sensitivity,
media order and descriptions, poll choices and the quote reference. Build
[history](https://docs.joinmastodon.org/methods/statuses/#history) oldest first,
ending with the current version. An unedited post needs no revision row.
Deletion hides the post, its history and dependent boosts. For local text
use the [M4 deletion rule](#version-and-deletion-records).

Keep [uploads](media.md#from-upload-to-post) in `media` and attachment order
in `post_media`. Verify ownership and processing state before attaching.
Apply the [same audience to the files](media.md#who-can-fetch-a-file) as to
the post. For a local [publish request](https://docs.joinmastodon.org/methods/statuses/#create),
serialize attachment changes on the parent row to prevent combining media
and a poll. Allow one poll per post and one ballot per voting account per
poll. Validate the selected choices against the mode and expiry. Changing
options or single/multiple choice mode [resets votes](https://docs.joinmastodon.org/methods/statuses/#edit).

Instance discovery reports a 5,000-character limit for local status text
on creation and edit in `configuration.statuses.max_characters`, the length of
a link in `characters_reserved_per_url` and that of a warning in the Fedis
extension `max_spoiler_characters`. Count Unicode scalar values, including whitespace
and combining marks. A whitespace-delimited token starting with lowercase
`http://`, `https://` or `xmpp:` counts as at most 23 scalars, including
any trailing punctuation. Mentions count in full. A warning has its own
500-scalar limit without link discounts. Poll choices also count scalars
literally. The source text must also fit in 20,000 UTF-8 bytes, even with
link discounts. The 96 KiB request cap applies to the whole encoded body.

With upload storage, send up to four distinct string IDs in JSON `media_ids`
with nonempty status text. Creation also accepts repeated `media_ids[]`
form fields. Images and `gifv` can mix. Audio and video each stand alone.
Supply optional JSON `media_attributes` entries for listed IDs, for example
`{"id":"7","description":"Sunrise","focus":"0,0.5"}`. Use the same limits
as draft uploads. Explicit attachment lists require status write access
and the uploading membership's `upload_media` permission for new files.
On edit, [omit the list](#complete-edits-in-m12-08) to preserve attachments or send `[]` to remove them.
A file stays bound to its original post for history. Each revision records
the ordered IDs, file versions, descriptions and focus in `post_media`.
Status and history reads return `media_attachments` under the post's access
checks. File serving awaits M7-16.

For local polls, send a JSON `poll` object with 2–4 distinct `options` (up
to 100 characters each), `expires_in` (1–2,592,000 seconds) and optional
`multiple` and `hide_totals` booleans. An edit without `poll` preserves it, and null removes it.
A replacement with different choices, order or mode gets a fresh ID. Other
updates retain ballots and set expiry relative to the edit. The current
status and `GET /api/v1/polls/{id}` show participation counts. With
`hide_totals`, individual option counts stay null until expiry. History
captures the old projection at edit time without personal votes.

Submit zero-based indexes in `choices` to `POST /api/v1/polls/{id}/votes`.
Voting requires `write`, status read access and `manage_interactions`.
Serialize on the parent before checking current visibility, poll identity
and expiry. Only members with interaction access can see their account's
selections. A local deletion removes both poll and ballots.

Voting on an imported poll saves the account's `own_votes` and queues
[private vote Notes](federation.md#poll-ballots-in-m7-08a) in the same
transaction. The response confirms local submission. Counts come from
the author and may lag or exclude a vote the peer rejected. Replacing
the poll clears those selections and cancels pending Notes.

## Writes and timeline reads

Persist the post, related rows and [pending delivery](project-structure.md#publishing-a-post)
in one transaction. For a client retry, scope the `Idempotency-Key` to the
account for one hour and recheck access before returning an existing result.
For [inbound federation](federation.md#who-can-change-what), deduplicate
activities by activity URI and match objects by object URI. Record newly
authorized recipients separately. An authorized update can change an
existing object.

Start with indexes that serve specific reads or enforce uniqueness.

```sql
CREATE INDEX posts_by_author ON posts (author_id, id DESC)
    WHERE deleted_at IS NULL;
CREATE INDEX post_replies ON posts (reply_to_uri, id)
    WHERE reply_to_uri IS NOT NULL AND deleted_at IS NULL;
CREATE UNIQUE INDEX one_live_boost ON posts (author_id, boost_of_id)
    WHERE boost_of_id IS NOT NULL AND deleted_at IS NULL;
```

Batch-load relations for a page of visible posts. Measure query count,
page latency and storage per post before adding caches or further indexes.

## Verification

Isolated PostgreSQL 19 checks covered audience rules, unfollowing, revision
history, quote revocation, favourite and ballot uniqueness, boost visibility,
undo and reboost, deleted parents and concurrent media and poll changes.
Four concurrent submissions with one account and idempotency key created
one post. Four concurrent boosts by one account produced one active wrapper.

The [Mastodon v5.0.4 reference test](compatibility.md#first-compatibility-matrix)
checks retries, approval, edit history and loss of access after unfollowing
for a local private post. Repeat against Fedis and between servers. Include
remote source text, redacted quotes and access to nested content after a
block or membership change.
