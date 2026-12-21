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
| Links | `reply_to_id`, `reply_to_uri`, `boost_of_id` | Keep an unresolved parent URI until a local ID is available. |

For a **local post**, keep the original text for [editing](https://docs.joinmastodon.org/methods/statuses/#source)
and render the HTML body on write. For a **remote post**, store the
[sanitized HTML](https://docs.joinmastodon.org/spec/activitypub/#sanitization)
once. Leave the local composition source empty. Derive origin from the author.
Keep viewer-specific data such as quote previews and favourite flags out of
the stored HTML.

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

Keep explicit recipients in `post_recipients(post_id, account_id, mentioned)`.
The flag distinguishes a visible mention from a silent recipient. Resolve
the audience from verified addressing, never from a handle in the body.
Check follows at read time. A timeline entry or a delivery receipt grants
no lasting access. Use the same rule for context, history, embedded posts,
streaming, notifications and [search results](search.md#what-a-reader-can-find).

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

## Edits, media and polls

On edit, lock the post, archive the previous version in `post_revisions` and
update the current row in one transaction. Preserve text, warning, sensitivity,
media order and descriptions, poll choices and the quote reference. Build
[history](https://docs.joinmastodon.org/methods/statuses/#history) oldest first,
ending with the current version. An unedited post needs no revision row.
Deletion hides the post, its history and dependent boosts. The retention
period for content and the minimal record needed to prevent replay remain open.

Keep [uploads](media.md#from-upload-to-post) in `media` and attachment order
in `post_media`. Verify ownership and processing state before attaching.
Apply the [same audience to the files](media.md#who-can-fetch-a-file) as to
the post. For a local [publish request](https://docs.joinmastodon.org/methods/statuses/#create),
serialize attachment changes on the parent row to prevent combining media
and a poll. Allow one poll per post and one ballot per voting account per
poll. Validate the selected choices against the mode and expiry. Changing
options or single/multiple choice mode [resets votes](https://docs.joinmastodon.org/methods/statuses/#edit).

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
CREATE INDEX post_replies ON posts (reply_to_id, id)
    WHERE reply_to_id IS NOT NULL AND deleted_at IS NULL;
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
