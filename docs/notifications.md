# Notifications and Web Push

## Decision

Keep one durable notification per event and recipient account.
Each membership has its own read position, dismissals and authorized view.
Each access token can have one push subscription. The inbox works even if
the push service is offline.

Jo and Sam manage `@project`. Both can see a favourite. Only Sam may read
direct messages. A private mention contributes nothing to Jo's list, group
samples, unread count, live stream or push queue. Clearing Jo's inbox does
not change Sam's view.

## From an event to the inbox

1. Commit the source change and [pending work](jobs.md#publishing) together.
   Identify the event independently of the job attempt. A retry of a
   favourite keeps its event ID. A new favourite after an undo gets a new ID.
2. Expand local recipients in bounded batches. For alerts about a followed
   author's new posts, read only opted-in follows using a partial index on
   `(author_id, follower_id) WHERE notify`. Resume by follower ID. Check
   [post access](posts.md#who-can-read-a-post) and current preferences.
3. Apply the account's [notification policy](#filtering-and-requests).
   For accepted and filtered events, store the recipient, type, source ID,
   sender, optional target, group key, filter state and creation time.
   Enforce uniqueness on `(recipient_id, type, source_event_id)`. Load the
   current post or other target when reading. Avoid copying message bodies.
4. For newly accepted rows, record [streaming work](streaming.md#from-a-post-to-a-live-update)
   and pending sends for eligible subscriptions in the same transaction.
   Commit the batch cursor with the effects. An undo or deletion withdraws
   the affected alert and cancels unsent work. Keep deduplication records
   through the retry window so cleanup cannot recreate an old alert.

Serialize short writes per recipient. Lock inbox rows in account ID order
before allocating notification IDs with a PostgreSQL `bigint` identity
and [`CACHE 1`](https://www.postgresql.org/docs/19/sql-createsequence.html).
Otherwise an older ID might commit after a reader has already marked a
newer ID as read. Batch work for busy recipients. Never hold these locks
during external calls. Measure contention on popular accounts.

### Account inbox in M8-07

Migration 0082 uses the existing local post jobs and captures remote post
inserts and withdrawals, late remote mentions, favourites, follow requests,
active follows and quotes. Boosts use the wrapper ID as their
source and the original as their target. A pending or accepted quote uses the quoting
post ID and the original in the same way. [Requests](posts.md#requests-and-decisions-in-m12-05a)
from this server alert as well since M12-05a. A follow request and its approval
share an edge ID but have different types. Undo removes the alert. A worker
must still lock the live source to write, so a delayed retry cannot restore it.
It locks the recipient first, as the [lock order](jobs.md#lock-order-in-m12-11a) demands.

The leased worker runs `fedis.notification_batch` and commits the cursor
with up to 64 candidates. A late mention replaces an opted-in status alert in place, retaining its
inbox ID. Retries cannot downgrade it.
Post alerts exclude replies, boosts and direct or limited audiences. The
worker checks current follows and opt-ins against a snapshot taken at enqueue.
`local_follows.notify` defaults to false. Clients set it with [`notify` on
follow](accounts.md#individual-permissions).
Existing jobs without a snapshot can still deliver mentions. Deletion jobs
remove rows in batches. The recipient account row serializes ID allocation.

The inbox holds IDs and event metadata only. No device configuration is
required. Membership checks at read time, grouping,
streaming and delivery are subsequent tasks. There is no historical
backfill for events without pending work.

### Names in M12-01

A [local mention](posts.md#names-in-m12-01) uses the same job and the same rules as a
remote one. The post is the source event, so everybody hears once per post, however
often its author edits, removes or repeats the name. An edit now runs the job for
mentions, and followers who asked for new posts still hear only about the first version.
An alert stays when its name goes, as in Mastodon. A member who cannot read the post
does not see it. A reply that names nobody alerts nobody.

Both notification APIs now return the same `account` as posts do. Until 0143 it lacked
`created_at`, `note`, `header` and other required fields, and Mastodon for Android showed
an error in place of every notification.

### Moderation warnings

Migration 0171 queues one `moderation_warning` notification per local
profile decision in the same transaction as the
[private notice](moderation.md#appeal-inbox-and-review). The worker writes
the warning to the affected profile's inbox. Owners use the mailed code
while their profile is suspended or their login is frozen. A current owner sees a
warning only if their membership received the original notice. This applies
to lists, detail, groups, counts, streams and device delivery. A limited
profile's own warnings stay visible. A new owner sees warnings for decisions
that arrive during their ownership.

The affected profile is both `account` and `moderation_warning.target_account`.
The warning contains the decision ID, action, creation time, any post ID tied
to a post decision, and the appeal state. `text` is empty. The appeal's text
is visible only to its author. With a `supported_types[]` list that omits
`moderation_warning`, the response also supplies a `fallback` with a browser
link when Fedis serves the web client. Apps that open `/disputes/strikes/{id}`
reach `/appeal`. See the
[v5.0.4 comparison](compatibility.md#m14-12-moderation-warnings).

## Filtering and requests

Apply blocks, notification mutes, muted conversations, [moderation rules](moderation.md#restrictions-and-appeals)
and access restrictions first. A sender exception may waive optional
filtering only. Follow the [v5.0.4 type flags](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/notification.rb#L36-L108)
and [policy conditions](https://github.com/mastodon/mastodon/blob/v5.0.4/app/services/notify_service.rb#L106-L212)
for follows in both directions, new accounts, unsolicited private mentions,
limited accounts and bots. Check the [30-day account and three-day follow thresholds](https://github.com/mastodon/mastodon/blob/v5.0.4/app/services/notify_service.rb#L21-L51).
Apply the strongest matching action.

| Action | Result |
| --- | --- |
| `drop` | Keep the underlying activity but create no notification. |
| `filter` | Store an ungrouped row outside the ordinary inbox. Suppress live alerts, push and email. |
| `accept` | Show the notification to eligible members and evaluate each delivery channel. |

Use the [v2 policy](https://docs.joinmastodon.org/entities/NotificationPolicy/)
and translate the older [v1 boolean settings](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/notification_policy.rb#L28-L59).
For [filtered mentions and quotes](https://github.com/mastodon/mastodon/blob/v5.0.4/app/services/notify_service.rb#L255-L261),
maintain one request per recipient and sender. Compute counts and the latest
preview only from rows the viewer may see.

Managing the account's policy or accepting and dismissing requests affects
the whole profile. Require a separate management permission and access to
the affected items. Serialize changes for the sender and recipient. On
acceptance, allow future notifications from the sender and merge the pending
rows in batches. Emit [`notifications_merged`](https://github.com/mastodon/mastodon/blob/v5.0.4/app/workers/unfilter_notifications_worker.rb#L35-L43)
on completion, without replaying old pushes. Dismissal removes only the
pending request and its filtered rows. Keep later arrivals outside that batch.

### Request handling in M8-08

Migration 0083 keeps the policy and the decisions. [M12-15](#requests-and-policy-in-m12-15) serves both
to clients. Managers and owners have `manage_notifications` by default.
A decision requires access to every pending item from that sender.

Patch the six `for_*` fields with action strings or supply `filter_*`
booleans. Sender age uses the local account ID timestamp (first observation
for remote actors). Existing follows start the three-day window at upgrade.
These rules cover the event types emitted by M8-07.

Requests are derived from pending rows, grouped by sender. As in v5.0.4, `follow_request` is filterable. A filtered follow alert
alone opens no notification request. The pending follow remains actionable
through `/api/v1/follow_requests/{id}` and its authorize and reject routes.
A decision records the highest pending ID under the inbox lock. Acceptance
also supplies the ongoing sender exception. Leased jobs apply disjoint
ID ranges in pages of 64, rechecking access and retaining suppression keys
for retries. Completion records a timestamp and wakes listeners with an
empty `notifications_merged` signal. M8-11 owns client stream delivery.
Suppression keys and decision history currently have no expiry.

### Requests and policy in M12-15

[`requests.rs`](../src/notifications/requests.rs) serves them with
[migration 0154](../migrations/0154_alert_requests.sql). Reading takes `read:notifications` or `read`,
changing `write:notifications` or `write` and the permission `manage_notifications`.

| Request | Answer |
| --- | --- |
| `GET /api/v1/notifications/requests` | Pages of 40 requests, at most 80, the newest first |
| `GET /api/v1/notifications/requests/:id` | One request, or 404 |
| `POST …/requests/:id/accept` and `/dismiss` | `{}`, or 404 if it is not open any more |
| `POST …/requests/accept` and `/dismiss` with `id[]` | `{}`. IDs that are gone are left out. More than 256 give 422. |
| `GET …/requests/merged` | Whether everything that was accepted has arrived in the inbox |
| `GET`, `PATCH`, `PUT /api/v2/notifications/policy` | Six rules with `accept`, `filter` or `drop`, and a summary |
| `GET`, `PATCH`, `PUT /api/v1/notifications/policy` | Five of them as yes and no. "Yes" stands for `filter` and `drop` and sets `filter`. |

- **A request has the ID of its first entry** that waits. After a decision a later entry makes a
  new request with another ID, so an old page never decides about what came after a decision. If the first
  post is deleted, the ID changes as well. The old one then gives 404 and the list has the new one.
- **Members see what their role lets them read.** Neither the ID, nor the number, nor the times tell
  an editor that a private mention waits as well. Only a decision does. It covers everything that
  waits, so a member who cannot read all of it gets 403, for several requests at once without any change.
- **Counts** include mentions and quotes and stop at 100, and so does the summary. Likes, boosts and
  follows wait along with them.
- "Clear" also hides from a member what waits by then. Others still see it, and a decision covers it.
- A muted person's request returns with the end of the mute. In Mastodon it is gone.

**Limited people.** Until 0154 nothing from a stranger whom [the staff has limited](moderation.md#who-can-act)
ever arrived, whatever the policy said. Now `for_limited_accounts` decides. It is `filter` at first,
so these people wait in a request. What they had sent before the limit stays hidden
unless somebody accepts them or the rule says `accept`. `fedis.alert_people` returns NULL for them.

**Bots.** `for_bots` uses what their server says in the profile that Fedis
[shows](federation.md#remote-profile-views). It is refreshed before an incoming post becomes an alert. If the
server does not serve it, Fedis does not know.

`fedis.request_page` groups the waiting mentions and quotes with an index of their own and then checks only
the latest 100 of each person on the page. Until then every read checked all of them. Measured on
2026-12-26 with PostgreSQL 19 in memory, in milliseconds. All of them were private mentions, two from each person.

| | 1,000 | 10,000 | 100,000 |
| --- | --- | --- | --- |
| 64 requests without people and posts, before | 510 | 5,050 | |
| Page of 40 requests, whole | 46 | 53 | 91 |
| Policy with its summary | 10 | 13 | 33 |
| Page for a member who may not read any of it | 2 | 8 | 74 |
| Accept one request | 5 | 6 | 25 |
| Page if the staff has suspended everybody | 3 | 10 | 221 |

If a member has dismissed some of these 100, `fedis.request_size` goes on with older ones until
it has counted 100 or nothing is left.

### Mutes in M12-12

A [muted person](accounts.md#individual-permissions) causes no alerts, unless the mute lets them
through. `fedis.alert_visible` checks that on every read, so older alerts of that person leave
the inbox, the counts, open streams and the queue for devices at once. They return with the end
of the mute. What happens during the mute never becomes an alert.

`fedis.muted_alert` decides once, when an alert would begin. It stops

- a mention in a post that also names a muted person or answers one, if the mute covers alerts
- the alert about a new post that [home](timelines.md#mutes-in-m12-12) leaves out
- everything about a post in a muted conversation, except for quotes, which begin their own

The first two apply to somebody the reader has blocked as well, with
[migration 0153](../migrations/0153_blocked_names.sql) since M12-14.

An alert that was there before stays in the inbox. A device that has not heard of it yet does not
ring any more.

`POST /api/v1/statuses/:id/mute` and `/unmute` change a conversation for the whole profile. They
need `manage_blocks`, `write:mutes` or `write`, and `read:statuses` or `read` for the answer. Any
post of the conversation will do. Posts carry the state as `muted`. Pages, streams and threads
show them as before.

A muted conversation is the first post that Fedis knows of it and everything below, up to 101
answers deep. [Deleting a post](posts.md#reply-context-in-m7-01) cuts the link to its parent, so
`clear_reply` gives every mute to the tombstone as well. Both parts share the number in
`thread_mutes.conversation`. A mute that begins after the deletion covers only its own part. If the
beginning arrives later from another server, the mute covers only what it covered before. Muting
again includes the rest.

`/unmute` ends everything that is connected by such a number or by answers, however it was muted.
With 2,000 muted conversations finding that takes about 40 ms. `mute_thread` holds the posts of the
thread and then the rows of the profile, and a deletion takes them in the same order. So one of
them waits, and no part stays muted by accident.

## Reading and grouping

Support the [individual API](https://docs.joinmastodon.org/methods/notifications/)
and the [grouped API](https://docs.joinmastodon.org/methods/grouped_notifications/).
Check `read:notifications` and `write:notifications` or their parent scopes
as appropriate. Apply [current membership rights](accounts.md#individual-permissions)
before counting, sampling, paginating or returning related objects. For
`admin.report` and `admin.sign_up` also require the relevant [staff grant](moderation.md#who-can-act).

- **v1.** List and fetch individual notifications by decimal string ID.
  Support sender, type and filtered-item controls. Preserve `supported_types`
  and the [reference fallbacks](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/concerns/notification_fallback_concern.rb#L14-L29).
- **v2.** [Group](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/concerns/notification/groups.rb#L6-L35)
  favourites and boosts separately per post, and follows and admin sign-ups
  separately per type. Anchor the group at the first event's UTC hour.
  Reuse it for hours 0 through 11. Look up the latest anchor under the
  inbox lock. Use `ungrouped-<id>` for individual results.
- **Pages.** Apply `grouped_types`, `types`, `exclude_types` and
  `include_filtered`. Return [group and page IDs](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/rest/notification_group_serializer.rb#L8-L18),
  counts, [up to eight sample accounts](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/notification_group.rb#L3-L26)
  and [deduplicated objects](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/rest/dedup_notification_group_serializer.rb#L3-L11).
  Preserve `expand_accounts=partial_avatars` and pagination links. Test
  group lookup and the accounts endpoint with groups crossing page boundaries.
- **Unread.** Count visible events in v1 and distinct visible groups in v2
  after the marker. [Default to 100 and cap at 1,000](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/api/v2/notifications_controller.rb#L9-L11).
  A new event in an already read group makes that group unread again.

Share [markers](https://docs.joinmastodon.org/methods/markers/) across devices
of one membership. Preserve the [marker scopes and conflict response](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/api/v1/markers_controller.rb#L3-L30).
Dismiss a single alert or the visible members of a group at a snapshot.
Clear through the current inbox ID under the same lock as insertion. Store
these changes per membership. This adapts the [account-wide clear operation](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/api/v2/notifications_controller.rb#L54-L62)
to shared accounts. Later arrivals remain visible.

### Individual API in M8-09

Migration 0084 and `src/notifications.rs` serve `GET /api/v1/notifications`,
`/:id` and `/unread_count`. The current membership's exclusions and target
access apply before the page limit (40) and unread limit. Links use only
returned IDs. The seven supported event types from M8-07 are all baseline
in v5.0.4, so `supported_types` survives pagination without generating a
fallback. New types require explicit eligibility and serialization rules.
Filtered rows are opt-in for lists and counts and available by ID.

`POST /api/v1/notifications/:id/dismiss` and `/clear` affect only the
calling member. They take the recipient lock, as do marker writes.
`GET /api/v1/markers?timeline[]=notifications` uses `read:statuses` or
`read`. POST accepts JSON or form data with `notifications[last_read_id]`
under `write:statuses` or `write`. This client position is independent
of dismissal and clearing. Concurrent writes and stale optional
`notifications[version]` values return 409. Only the notifications
timeline is implemented here.

### Grouped API in M8-10

Migration 0085 assigns keys in notification ID order during backfill and
on insertion thereafter. The anchor uses the inbox row's UTC creation
hour. Filtered arrivals remain individual even after acceptance.

`GET /api/v2/notifications` selects distinct keys in scan order, using
notification IDs for links. A group can recur on an older page. Its count
and sample include eligible earlier events up to the page's upper bound.
`/:key` expands the visible group without page fields and `/:key/accounts`
pages by event ID. With `expand_accounts=partial_avatars`, each sample's
first account is full. Other accounts appear once in `partial_accounts`
unless already full. Avatar URLs are empty until profile images exist.
`/unread_count`, POST `/:key/dismiss` and POST `/clear` share v1 membership
state. Group dismissal covers only visible events at the time of the write.

### Staff alerts

[Migration 0175](../migrations/0175_staff_alerts.sql) queues `admin.report`
for the first unresolved case about a profile. Submission serializes this
check per target, including verified federated `Flag` activities. Every
report still has its own case in the queue. An alert remains after its case
closes and the embedded report shows the current state when read. Reports
appear individually in v1 and v2. The sender is the reporting server as
in the [case queue](staff-workspace.md#reading-cases).

`admin.sign_up` comes from completing public sign-up with verified mail and
a passkey. The form, confirmation mail and operator provisioning do not
produce sign-up alerts. Successful sign-ups group by UTC hour with the same
12-hour window as follows, independently for each staff appointment. The
individual API also gives each sign-up its group key.

The worker expands up to 64 current appointments at a time. `read_report`
must cover the reported profile. `moderate_account` must cover the new
profile. Instance administrators qualify for both. The appointment must
predate the event and the recipient must still be active. A teammate acting
for the same profile or the appointee acting for a different profile sees
only their own inbox. The alert belongs to the designated membership and
is removed with the appointment, including when it is replaced. There is
no historical backfill.

The notification scopes and the matching live grant are required on both
APIs and streams. The same check applies before counting, paging, expanding
groups or queuing and sending push. The streaming router uses the membership
when forwarding a staff candidate and rechecks authorization before sending.
The two staff types are outside personal mute and filter policies. Case and
account queue links still require their own staff authorization.

Staff inbox responses and deliveries over the stream record a `staff_alerts`
inspection in the same transaction. The audit entry holds the operation
and representative alert and case or profile IDs, without names or report
comments. Counts and grouped pages record the entries used to represent each
group. A device can opt in to each type using the ordinary push subscription.
The push payload has the same generic text and fields as other alerts.

### A full inbox in M12-13a

A request ends after two seconds, whatever an inbox holds. [Migration 0152](../migrations/0152_inbox_speed.sql)
therefore reads only what the answer needs. The answers stay the same.

- `fedis.alert_page` goes through the alerts of a profile in ID order until it has enough groups for
  the page or the count. It takes 64 alerts first and up to 8,192 at a time after that. The filters of
  the request come first because they cost little. As soon as a group is found, the rest of it is
  skipped. The v1 API is the same with every alert on its own.
- `fedis.member_alerts` says which of the given alerts a member may see. It checks each person, server and
  post among them once. `fedis.alert_visible` applies the same rules with the same two functions,
  `alert_people` and `alert_posts`, when an alert begins.
- `fedis.group_members` reads the members of the groups on a page. The number in a group counts all
  of them, so one with 25,000 likes needs 25,000 checks.
- Devices and open streams check only the alert they are about. Until 0152 each new alert read the
  whole inbox once for every member, even if nobody had registered a device.

Measured on 2026-12-26 with PostgreSQL 19 in memory, in milliseconds. The senders were spread over 2,000
servers and half as many as the alerts. All alerts were unread unless the table says otherwise.

| | 1,000 before | 1,000 | 10,000 before | 10,000 | 100,000 |
| --- | --- | --- | --- | --- | --- |
| Page of 40 groups | 140 | 36 | 1,640 | 55 | 81 |
| Page of 40 single alerts | 140 | 15 | 1,194 | 22 | 36 |
| Count up to 100 unread groups | 161 | 12 | 1,202 | 37 | 50 |
| Count up to 1,000 unread groups | 166 | 15 | 1,208 | 118 | 235 |
| Count with everything read | 134 | 0.5 | 1,152 | 0.5 | 0.5 |
| Page with one group that holds them all | | 28 | | 105 | 912 |
| Page if the staff has suspended all senders | 61 | 19 | 589 | 109 | 991 |

The last two rows are the limits of this design. With 100,000 mentions of different posts by suspended
senders a page took 1.6 seconds. "Clear" helps at once, because nothing reads what lies below that mark.

#### How long alerts stay

Fedis keeps an alert for 180 days, read or not, also one that waits in a
[request](#filtering-and-requests). Mastodon keeps them without a limit. What an alert is about stays: the
post, the follower and the open follow request, which `GET /api/v1/follow_requests` still lists.
A group loses its oldest members first and thus counts less.

Each worker calls `fedis.expire_alerts` when it starts and every ten seconds. One call removes up to 256
alerts, thus 2.2 million a day for each worker. It locks the profiles first and leaves out whatever is busy, so nobody waits for it and it follows
the [lock order](jobs.md#lock-order-in-m12-11a). An edit runs the job for mentions again, and
so does a decision about a quote. Both kinds therefore leave a row in `notification_suppression`.

## Web Push

Follow [`/api/v1/push/subscription`](https://docs.joinmastodon.org/methods/push/)
with a user token carrying `push`. Keep a unique row per token ID, linked
to its membership through the grant. The bearer of the web client lasts only
an hour, so its row belongs to the [browser grant](authentication.md#m11-03-browser-grants) and
the membership instead. Any later bearer of both finds it again. `POST` replaces the subscription under
the token lock, `GET` reads it, `PUT` changes preferences and `DELETE` cancels
it. Preserve the [response fields](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/rest/web_push_subscription_serializer.rb#L3-L18).
Treat endpoints as secrets. Protect endpoint URLs and subscription keys at
rest, redact logs and keep private VAPID keys outside PostgreSQL.

M8-12 accepts JSON or URL-encoded forms with explicit `standard=true`.
Configure `FEDIS_PUSH_KEY` with a dedicated random 32-byte key encoded as
hex and `FEDIS_VAPID_PUBLIC_KEY` with the uncompressed P-256 public point
encoded as base64url. Keep both stable across restarts. The server seals
the endpoint and client keys together with XChaCha20-Poly1305 bound to
the grant digest. Missing or invalid configuration leaves cancellation
available. Registration screens DNS without sending to the provider.
The subscription ID is its revision. Preference updates replace the
settings without changing that revision.

Since [M13-07](tasks/m13.md#m13-07) `/api/v2/instance` publishes the public key as
`configuration.vapid.public_key`, without padding. It is absent as long as the
two keys above are missing or invalid.

`fedis.push_receiver` in [migration 0161](../migrations/0161_browser_alerts.sql) decides who
receives alerts through a row. The queue, the cleanup and both checks before
sending use it. A row of the web client counts while its browser is signed in, the
person is active, the membership exists and the profile is not suspended.
Changed rights end the token of an app and its row, but a browser stays signed
in. Its row stays as well, and each alert is still checked against the new rights.

M9-22 accepts `policy` at the top level or under `data` (`data[policy]`
in forms). If both appear they must agree. Conflicts, repeated policy
keys and invalid values return 422 before storage. A replacement `POST`
defaults to `all` when neither field is present. A `PUT` requires an
explicit policy so an alerts-only update cannot reset a restriction.

For M8-13, configure the worker with the same keys and
`FEDIS_VAPID_PRIVATE_KEY`, the matching base64url-encoded P-256 secret
scalar. Without the private key it leaves push jobs pending. Only new,
unfiltered inbox rows queue sends. The worker checks the lease, grant,
subscription, settings and member-visible inbox before connecting and
again before writing the request. The transport pins fresh DNS and
never follows redirects. It sends a one-hour ES256 VAPID token for the
endpoint origin with the instance URL as contact. Mozilla ECE encrypts
the generic alert using aes128gcm. The instance icon is `/push/icon.svg`.
English is the default until user locale preferences exist.
Failures currently leave work for lease recovery within the 48-hour
lifetime. Provider-specific scheduling and response handling follow in
M8-14.

1. Validate HTTPS endpoints at registration and again on every send under
   the [outbound policy](federation.md#request-signatures-and-remote-fetches).
   Never follow redirects. Validate `p256dh` and `auth` with a maintained
   Web Push library. Use [VAPID](https://www.rfc-editor.org/rfc/rfc8292.html)
   and [RFC 8291](https://www.rfc-editor.org/rfc/rfc8291.html) for standard
   subscriptions. Mastodon [defaults an omitted `standard` to false](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/api/v1/push/subscriptions_controller.rb#L49-L62).
   Verify the [legacy path](https://github.com/mastodon/mastodon/blob/v5.0.4/app/workers/web/push_notification_worker.rb#L42-L80)
   separately before advertising it. Reject unsupported modes at registration.
2. Check enabled alert types and [subscription policy](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/web/push_subscription.rb#L49-L63).
   `followed` means the recipient follows the sender. `follower` means the
   sender follows the recipient. `all` and `none` still respect alert settings.
3. Keep at most one pending send per notification and subscription revision. Store
   IDs only. Use a fresh revision on replacement, including delete and
   recreate. Recheck the grant, membership, subscription revision, alert
   settings, current target visibility and dismissal before each attempt.
   Cancel on revocation. An in-flight request may still reach the device.
4. Bound concurrency per provider independently of federation. Set the
   [TTL](https://www.rfc-editor.org/rfc/rfc8030.html#section-5.2) to the
   remaining lifetime. Start with the [48-hour reference ceiling](https://github.com/mastodon/mastodon/blob/v5.0.4/app/workers/web/push_notification_worker.rb#L7-L16).
   A successful response means provider acceptance. On `404` or `410`,
   retire only the matching subscription revision. Back off with jitter
   for timeouts, `429` and `5xx`, respecting `Retry-After` and expiry.
   Investigate authorization errors before deleting subscriptions. A lost
   response can cause a repeat push. Clients can deduplicate by account
   and notification ID.

### When a provider falls behind

Schedule ready subscriptions fairly within each provider. Bound pending work
per subscription and per provider. Discard expired or revoked attempts first.
If the queue is still full, skip new device alerts, count the omissions and
commit the inbox rows and streaming work normally. Never turn a hundred
missed alerts into a burst of retries on reconnect. A client can recover the
complete visible inbox through the [REST API](#reading-and-grouping).
Measure omissions, oldest pending age and provider throttling before fixing
the limits. Keep ordinary push delivery independent of the grouping option
chosen by a client on a particular page.

Migration 0089 groups providers by SHA-256 of the HTTPS origin. A digest
can reveal the provider by guessing. Endpoint paths and keys stay sealed.
Existing devices share a staging queue until the worker opens the device
and moves its pending work before connecting. Initial limits are 16 alerts
per revision and 256 per origin, including leased work. Upgrade keeps the
newest eligible backlog within those limits. Workers lease the least
recently served ready subscription, at most one outstanding send and one
start per second per origin. Retry delays start at 5–10 seconds and double
up to 2560–5120 seconds. A 429 or positive Retry-After on a retryable
response pauses that origin. Retries must fit within the original lifetime.

Operators can query `fedis.push_stats` for pending counts, oldest age,
skips, throttle counts and next eligible time. A busy provider row skips
admission to avoid blocking inbox writes. The separate `fedis.push_contention`
sequence counts those skips approximately, including aborted transactions.
The PostgreSQL 19 `provider_limits` fixture queued 272 of 306 device alerts
and counted 34 omissions while preserving all 17 notifications and live
changes. It observed one provider cooldown and continued delivery on the
other origin. Tune these initial limits against production queue ages.

## Push privacy and client compatibility

**Security difference.** Send a localized generic title and body,
an instance icon, preferred locale, notification ID and type. Omit the
sender, message, attachments, report details and OAuth token even inside
the encrypted payload. The [reference payload](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/web/notification_serializer.rb#L8-L37)
includes the access token. Fedis stores [token digests](authentication.md#mastodon-5-client-contract).
Clients can load details using their locally stored authorization.
The web client also gets `membership`, because one browser can act for several
profiles. It is the ID that [`open`](authentication.md#m11-03-browser-grants) takes and means nothing to anybody else.
The `push` scope alone grants no permission to fetch notification details.
The client and operating system control what appears on a locked screen.

| Client source inspected | Expected effect of omitting `access_token` |
| --- | --- |
| [Mastodon web v5.0.4](https://github.com/mastodon/mastodon/blob/v5.0.4/app/javascript/mastodon/service_worker/web_push_notifications.js#L81-L130) | Loading details with the supplied token fails. A generic fallback exists. [Quick actions](https://github.com/mastodon/mastodon/blob/v5.0.4/app/javascript/mastodon/service_worker/web_push_notifications.js#L188-L198) depend on the token. |
| [Mastodon for iOS](https://github.com/mastodon/mastodon-ios/blob/6891b7dfeced1dfca5161ed918dd48210a059dc4/MastodonSDK/Sources/MastodonCore/Service/Notification/MastodonPushNotification.swift#L10-L26) | The decoder requires a string token. Without it, the [notification extension](https://github.com/mastodon/mastodon-ios/blob/6891b7dfeced1dfca5161ed918dd48210a059dc4/NotificationService/NotificationService.swift#L49-L64) returns the original content before setting the title, body and badge. |
| [Mastodon for Android](https://github.com/mastodon/mastodon-android/blob/4f503d66bb5a67cd34895325ca41b5e5c6eb03dd/mastodon/src/main/java/org/joinmastodon/android/model/PushNotification.java#L10-L21) | The token field is optional. The [receiver](https://github.com/mastodon/mastodon-android/blob/4f503d66bb5a67cd34895325ca41b5e5c6eb03dd/mastodon/src/main/java/org/joinmastodon/android/PushNotificationReceiver.java#L128-L146) loads details using the local account. Verify actual delivery for each supported type. |

See [M8-15 fixture results](compatibility.md#m8-15-notification-client-fixtures)
for registration failures, Android policy handling and local token requirements.
Real device delivery remains unverified.

## PostgreSQL 19 experiment

Run [`bash docs/experiments/notifications.sh`](experiments/notifications.sh)
with Docker. Three fresh databases produced the same results.

- Eight concurrent sessions submitted the same 125 favourites each.
  The 1,000 attempts created 125 notifications, one group and 375 pending
  sends for three eligible subscriptions. Grouping changes the API response.
  It does not reduce device deliveries on its own.
- Checks covered hours 11 and 12, separate read markers, dismissals, clearing,
  blocking, filtered and dropped events. A private mention was eligible for
  two devices of one member. Replacement, token revocation and membership
  removal excluded obsolete work. A late failure left the replacement intact.
- Among a million followers, 10,000 had opted into new post alerts.
  PostgreSQL used the **328 KiB** additional partial index for a 500-ID page.
  This measures candidate selection only.

The fixture uses synthetic eligibility decisions. Next, measure lock waits,
group pagination under a burst, push queue age and provider failures.
Race a private post deletion with a retry and confirm that a revoked
membership receives no newly authorized delivery.
