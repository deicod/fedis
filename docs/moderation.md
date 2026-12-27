# Moderation

## Decision

Keep reports, decisions and active restrictions separate in
PostgreSQL. A report asks for review. A staff decision can impose a restriction.
Reopening the report or lifting a different restriction cannot undo it.
Apply current policy on every read and write while background jobs clean up.

## Who can act

| Authority | Scope |
| --- | --- |
| Instance administrator | All listed staff actions across the instance. Operator credentials are still required to manage appointments. |
| Account member | Report content the member may read. Mutes, blocks and personal domain blocks affect the acting profile. |
| Report reviewer | Read, assign and resolve cases. Inspect only the evidence needed for the case. |
| Moderator | Apply permitted post or account actions and issue warnings. |
| Federation administrator | Change instance-wide domain rules. |
| Appeal reviewer or auditor | Review appeals or read the audit trail under separate grants. |

Grant staff permissions to a **user**. Require a staff session or a token
bound to that user's designated staff profile and the matching admin scope.
An [account owner](accounts.md#individual-permissions) cannot delegate
instance privileges by inviting another member. Check current grants and
target authority [on every request](https://cheatsheetseries.owasp.org/cheatsheets/Authorization_Cheat_Sheet.html).
For changes, lock the grant and recheck it in the transaction. Revoke staff
sessions and tokens on loss of authority. Record the human operator privately.

The operator calls `fedis.set_staff(user_id, membership_id, actions, targets)`
to replace one appointment with up to 1,024 exact action and target pairs.
Use the canonical decimal ID of the affected account, or the canonical
domain for `manage_domain`. For staff audit events, `read_audit` targets
the decimal user ID of the appointment holder. `manage_instance` covers the
settings and rules of the instance and has the target `instance`. Scoped grants
never interpret a target as a wildcard.
The explicit `instance_admin` action with target `instance` covers the listed
staff operations on every account, domain and audit subject and on the
instance itself. It preserves
the same active user, designated membership, unsuspended profile, session
freshness and OAuth scope checks. The [operator CLI](administration.md)
appoints the original owner membership. `POST /admin/appointment` uses the
browser session, Origin and CSRF header with JSON `{"user":"1"}` to inspect
the latest appointment through `read_audit`. A null membership
withdraws the appointment. Replacement clears admin codes and tokens on
the old and new memberships. The staff session is the combination of a
live appointment and a browser login verified after appointment within
the last five minutes. Withdrawal ends this authority immediately while
ordinary browser access continues. Admin OAuth consent and the
[staff bearer](authentication.md#m14-01-staff-bearers) of the web client require the
same fresh verification.

Inside each protected transaction, derive the action and target from
the operation and locked resource. Call
`fedis.authorize_staff(token_digest, session_digest, action, target)`
with exactly one credential. Deny a null result. Keep the transaction
open through the protected operation and use the returned user ID for
private attribution. Admin scopes remain outside discovery until the
corresponding HTTP resources exist. The reference has no scope for instance
settings, so `manage_instance` needs `admin:write` as a whole.

## From report to decision

1. Accept [`POST /api/v1/reports`](https://docs.joinmastodon.org/methods/reports/)
   with a user token, `write:reports` or `write` and permission to report as
   this account. Validate the [v5.0.4 fields](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/api/v1/reports_controller.rb#L21-L27).
   Check every status and collection against the target and the reporting
   member's access. Avoid revealing whether a hidden ID exists. The
   [reference service](https://github.com/mastodon/mastodon/blob/v5.0.4/app/services/report_service.rb#L83-L90)
   can include discarded statuses. Fedis requires a current read grant to
   attach evidence to a new report. Allow reporting the account on its own.
2. Store one report with the reporter, target, time, comment, category and
   applicable rule versions. Support [`other`, `spam`, `legal` and `violation`](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/report.rb#L53-L67).
   Rule IDs imply `violation`. Check the rules and enforce the reference
   1,000-character local comment limit. Return the [client report](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/rest/report_serializer.rb#L3-L24).
3. Pin the reported revision and just the relevant [media](media.md#deletion-and-recovery)
   under a case-specific hold. Keep staff notes and evidence outside normal
   timelines, search and public storage. Require separate, logged access to
   restricted evidence. A reported message grants no access to the rest of
   the conversation. Expire holds after review and appeal under an explicit
   retention policy. Record extensions with a reason and a new deadline.
4. Support the [admin report API](https://docs.joinmastodon.org/methods/admin/reports/)
   for filtering, inspecting, updating category and rules, assigning to self,
   unassigning, resolving and reopening. Require `admin:read:reports` or
   `admin:write:reports` as appropriate, or the corresponding parent scope.
   Keep assignment separate from resolution. Index open reports by target
   and ID. The [staff inbox](notifications.md#staff-alerts) alerts reviewers
   when a target gets its first unresolved case. The queue retains each report.
5. Check the report target and expected revision. Commit the decision,
   affected report transitions, restrictions, audit events and
   [pending work](jobs.md#claiming-and-finishing-work) together. Increment
   the revision on each change. A reviewer may resolve a case without a
   sanction. Replaying a completed command must never repeat its effects.

### Local submission

Migration 0092 and `src/statuses/reports.rs` accept JSON and URL-encoded
forms up to 16 KiB, with up to 20 distinct status IDs and 20 distinct
rule IDs. Use decimal strings for IDs. Managers and owners can submit by
default. The `submit_reports` override applies per membership. Report scope
allows the visibility check without returning post content. A missing,
blocked or suspended target, unavailable collection, or any unavailable
or mismatched post fails the whole submission with 404. Fedis has no
reportable collections yet.

Staff manage the rules in [the instance settings](staff-workspace.md#reading-and-changing-the-settings).
`fedis.report_rules` keeps their IDs, revisions and descriptions, also of retired
rules. Submission snapshots matching rules, the selected posts
and their local media versions. For boosts this includes the accessible
original. Only the submitted IDs appear in the response. Deleting a post leaves the case copy and
durable renditions protected from retirement. Remote documents retain
metadata only. Submission never fetches or pins disposable cache files.
Future release of one case's
`report_media` rows must leave every other case's pins intact.

### Case review

Use a staff bearer token with the corresponding admin scope and a grant
for the reported account. `GET /api/v1/admin/reports` lists the cases of all
accounts with a `read_report` grant and `GET /api/v1/admin/reports/{id}` returns one.
Both answer in [the reference's format](staff-workspace.md#reading-cases) without the
identity of the reporter, the membership or another reviewer. Treat comments as sensitive
untrusted input. Append `/evidence/{post_id}` for a separate, logged
inspection of one saved revision and media metadata. No file URLs or
general visibility grants are issued. Unknown cases and missing target
grants both return 404. Without any `read_report` grant the list returns 403.

POST to the same case path with one of these suffixes.

- `/assign_to_self` claims an unassigned open case. `/unassign` releases an
  assigned open case. Both require `assign_report`.
- `/resolve` closes an open case without sanction. `/reopen` restores a
  closed case. Both require `resolve_report` and preserve assignment.
  Open cases hold evidence indefinitely. Resolution sets a minimum
  30-day hold. Reopening clears the deadline. See the [appeal hold](#appeal-inbox-and-review) before
  releasing evidence.

`PUT` to the case path [corrects category and rules](staff-workspace.md#correcting-a-case)
and requires `resolve_report` too.

Send the displayed revision in `X-Report-Revision` on writes. Stale or
invalid transitions return 409. Successful writes return the whole case. Without a
`read_report` grant for the account they return only case ID,
revision, resolution and assignment flags and resolution time. Each
successful operation commits a case-linked event indexed under the
reviewing user before responding. Evidence reads record the post ID, and each page
of the list records which cases it has shown.

The [v5 admin API](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/api/v1/admin/reports_controller.rb#L37-L68)
does not require a revision. For clients without one, read the current
revision at request start and condition the write on it and a valid state
transition. This detects overlapping changes. Detecting an outdated screen
also requires a client-supplied precondition.

## Federated reports

Use an ActivityStreams [`Flag`](https://www.w3.org/TR/activitystreams-vocabulary/#dfn-flag)
with a stable activity URI per destination. Separate payloads allow a retry
to remain within the original disclosure.

**Outbound.** Default `forward` to false. With explicit forwarding to a remote
target, default to the target origin only. An explicit `forward_to_domains`
list replaces that default, including an empty list. Normalize and deduplicate
up to 32 domain names. Clients should warn before submission that the
comment or reply context could identify the reporter. Derive eligible inboxes
from verified actors and replies, never
from caller-supplied URLs. Recheck access, routing and policy at send time.
Cancel a stale delivery if its approved contents are no longer permitted.
Fedis checks the original grant and status revisions on each attempt. A
revoked grant cancels pending delivery. One personal inbox per domain
receives the Flag, using the lowest eligible parent author ID for replies.

For an app the grant is its token. The [web client](web-client.md#reporting) has bearers
that last an hour, so its Flags belong to the
[browser grant](authentication.md#m11-03-browser-grants) in `report_flags.grant_id`
([migration 0164](../migrations/0164_browser_reports.sql)). They wait as long as the person
stays signed in there and end with a sign-out, the membership or the permission to report.
Blocking the reported person afterwards withdraws nothing, although it ends the follow that had shown
posts to followers. A block by the reported person still cancels the delivery, and so does every
other way of losing access to a selected post.

| Destination | Allowed contents |
| --- | --- |
| Target origin | Target actor URI, selected authorized status and collection URIs and the report comment |
| Explicitly selected reply domain | Target actor URI and only the selected public replies to that domain |
| Other domain | No delivery |

Sign as the local instance actor. Omit the reporter's identity, team roster,
staff notes, raw evidence and private media links. Tell reporters that the
comment or context can identify them. The API's `forwarded` flag records
that Fedis queued forwarding to the origin. Track delivery outcomes separately.

**Security difference.** Mastodon v5.0.4 [forwards the same payload](https://github.com/mastodon/mastodon/blob/v5.0.4/app/services/report_service.rb#L55-L81)
to eligible reply servers. That [payload includes the comment and object URIs](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/activitypub/flag_serializer.rb#L15-L39).
Fedis withholds the comment, unrelated references and restricted replies
from additional destinations. They may receive less context.

**Inbound.** Verify the [signer, actor and activity ID](federation.md#receiving-an-activity)
and enforce `reject_reports`. For each [locally relevant target](https://github.com/mastodon/mastodon/blob/v5.0.4/app/lib/activitypub/activity/flag.rb#L6-L35)
create at most one report per verified activity URI and target. Match
objects already known to belong to that target. Missing or unverified
references cannot trigger arbitrary fetches or unlock private material.
Treat the comment as untrusted text. Never relay an inbound report, expose
the case to the sender or impose a restriction solely because of a `Flag`.

Migration 0095 records the verified sender URI separately from local
memberships. Direct Flags need a same-origin ID. Admission and the
federation worker both check report policy. A Flag may name multiple
active local accounts. A known remote target needs a referenced reply
to a live local post. Match at most 21 references by exact URI, including
embedded IDs. Pin only live public or unlisted posts by each named target.
Ignore collections and restricted posts. Keep the first 1,000 characters
of string content as text. A replay cannot amend an existing case.

## Restrictions and appeals

For [`POST /api/v1/admin/accounts/:id/action`](https://docs.joinmastodon.org/methods/admin/accounts/)
require account action permission and `admin:write:accounts` or `admin:write`.
Check that any supplied report concerns the target. Store each active
restriction with its source decision. Evaluate all applicable restrictions.

| Action | Effect |
| --- | --- |
| `none` | Record a warning or close a report without restricting the account. |
| `sensitive` | Mark the account's media as sensitive. Preserve the author's own markings when lifted. |
| `silence` | Limit local discovery and unsolicited notifications. Keep existing follows and require approval for new follows from the limited account. |
| `disable` | Freeze the identified local login across its memberships. Revoke its sessions, grants and live access. Preserve published content. |
| `suspend` | Hide the profile, posts and files from ordinary access. Prevent all members from acting as that account. Revoke affected grants and close its streams. |

M9-07 accepts form or JSON fields `type`, optional `report_id` and private
`text` (up to 1,000 characters). Use the target's `moderate_account` grant
and additionally `warn` for `none`. The response contains the decision
`id` as a decimal string. To lift one decision, send `type=reverse` with
its `decision_id` to the same endpoint under the same permissions.
Report resolution is independent of [appeal review](#appeal-inbox-and-review).
With a `report_id` the decision raises the [revision of the case](staff-workspace.md#deciding-because-of-a-case).

Silence filters account, tag and post searches, public and tag feeds,
tag subscriptions and alerts unless the viewer is the author or an active
follower. New alerts [wait in a request](notifications.md#requests-and-policy-in-m12-15)
unless the profile has chosen otherwise. Exact account lookup, profile posts and direct status access
retain their usual audience checks. A profile read by ID says `limited: true`,
as in Mastodon, also for people on a silenced server. New local and incoming follows from
a silenced account stay pending until approved. Media sensitivity applies
per revision with attachments, including newly serialized local Notes.
Already queued federation payloads retain their original snapshot.

Mastodon [maps `disable` to a user](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/admin/account_action.rb#L86-L90).
For a shared profile Fedis must never guess which [login](accounts.md#ownership-and-access-changes)
to freeze. Reject an ambiguous account-based request with `422`. Require an
explicit user target for a login freeze unless [nobody else is affected](staff-workspace.md#deciding-about-an-account).
Show the affected profiles before confirmation. A profile suspension leaves unrelated profiles usable.

For `type=disable`, send the decimal `user_id` of a member of the target
account. Display the returned `profiles` array of decimal account IDs.
After confirmation repeat the request with `confirm_profiles` set to the
same IDs in order, joined with commas (for example `12,34`). Both calls
require `moderate_account` for every profile. Missing authority, a mismatched
report, an already disabled login or a stale list returns `404`. The
confirmation records the moderator and affected user, calls
[`disable_user`](accounts.md#disabling-a-login) and returns the decision
`id`. Revoked tokens lose push subscriptions by cascade and live writers
exit on the next grant check. Staff lift this one freeze with `reverse` or every freeze of
the profile with [`enable`](staff-workspace.md#lifting-a-restriction). `fedis.login_freezes` keeps when it ended.
An operator who [disables the login](administration.md#operator-commands-and-recovery) meanwhile takes over, and then neither
staff nor an appeal reactivate it. An approved appeal only ends the freeze that it is about.

Send `type=suspend` for the whole profile. The first active decision hides
the account and invalidates its authorization codes, tokens, push
subscriptions, invitations and owner proofs. Live streams close on the
next grant check. Members retain their browser sessions and unrelated
profiles. Lifting the last decision restores visibility without restoring
credentials or changing anyone's login state.

For a local suspension, queue an [actor update](https://github.com/mastodon/mastodon/blob/v5.0.4/app/services/suspend_account_service.rb#L44-L52).
For remote accounts, keep origin state independent of local restrictions.
An incoming [reinstatement](https://github.com/mastodon/mastodon/blob/v5.0.4/app/services/activitypub/process_account_service.rb#L295-L305)
can only lift the origin's restriction. Fedis records that state on validated
actor discovery. Direct processing of inbound profile Updates remains open.

For both suspension and reinstatement the `actor_update` job walks up to
64 followers per batch. Only remote follows already active at the change
qualify. Each attempt checks the current revision, original follow, blocks,
recipient suspension, destination and federation policy. A current delivery
lease permits signing the [profile Update](compatibility.md#m9-08a-profile-suspension)
even while ordinary actor lookup and signing are disabled. The Update
includes the public key and suspension flag. The reason stays private.

For individual posts, [sensitive marking and removal](staff-workspace.md#acting-on-one-post)
need `moderate_post`. Never issue an author `Delete` for another server's post.

Notify the affected local user or authorized team owners of the decision,
reason, rules, deadline and appeal route without disclosing the reporter.
Keep an authenticated appeal route available even while normal access is
disabled. Start with the reference's [one appeal per warning](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/appeal.rb#L29-L36),
[20-day appeal window](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/account_warning.rb#L31-L55)
and [30-day suspension retention](https://docs.joinmastodon.org/admin/moderation/).
Pause irreversible cleanup during a pending appeal. Record approval or
rejection once. Approval reverses only the original decision where possible.
Never recreate severed follows, deleted data or revoked credentials implicitly.

### Appeal inbox and review

Migration 0099 delivers new local decisions to a private inbox at commit.
A freeze goes only to that login. A profile decision goes to the owners
at the time of the decision who still hold those owner memberships.
Each notice gives the action, target, reason code (case category or
`moderation`), case rules, deadline and submission route. Staff text,
reporter and report comment stay private. Older decisions have no backfill.
For a [single post](staff-workspace.md#acting-on-one-post) the notice also has its
`status_id` and `copies_deleted`, which is true after a removal because
copies on other servers don't come back. It never repeats the text.

The [decisions page](web-client.md#decisions-and-appeals) works without a
login. Inboxes for usable profiles also get a
[moderation warning](notifications.md#moderation-warnings).

Send JSON to `POST /appeals` without a session or OAuth grant.

1. Send `{"action":"link","email":"alice@one.test"}`. The response is 204
   even for unknown addresses. The isolated harness uses
   `LocalMail::take_appeal` to collect a fresh 15-minute proof. A new
   proof replaces the previous one and grants no ordinary access.
2. Send `{"action":"inbox","proof":"…"}` for up to ten notices, newest
   first. Use the last decimal string ID as `before` for the next page.
   A wrong or expired code returns 404. A valid code with no decisions the
   reader may see returns `[]`. Each notice includes `username`, `created_at`,
   `lifted_at`, `can_appeal`, `submitted_at`, `approved` and `message`.
   Other eligible owners see the state of an appeal and receive `null` for its
   message. A former owner loses access to both the notice and submission.
3. Send `{"action":"submit","proof":"…","id":"12","message":"…"}`
   with up to 2,000 characters before 480 hours have elapsed. Success
   returns 204. All recipients share one submission per decision.

[`GET /api/v1/admin/appeals`](staff-workspace.md#reading-and-answering-appeals) lists what waits.
Use `POST /api/v1/admin/appeals/12` with JSON `{"action":"read_appeal"}`,
`approve` or `reject`. Require `admin:write:appeals` or `admin:write` with
`review_appeal` on the target and every profile in a confirmed freeze.
Reads and outcomes are audited. Only one outcome commits. Approval
reverses the specific decision about a profile or post or returns the frozen login to
its previous state without issuing credentials. A pending appeal keeps a removed
post beyond the 480 hours. Without one the worker deletes the private copy then.

The maintenance owner can call `SELECT fedis.expire_evidence(42)` for one
report in a read committed transaction. Cleanup locks the case and checks
resolution, its hold deadline, 720 hours since each linked local decision
and any pending appeals. It removes only retained post snapshots and
their media pins. Existing media cleanup handles newly unpinned files.
Evidence purge remains manual. [SMTP delivery](administration.md#mail-delivery)
covers appeal confirmations even for disabled users.

## Domain rules

Support [admin domain blocks](https://docs.joinmastodon.org/methods/admin/domain_blocks/)
with distinct read and write scopes. Keep private comments staff-only and
respect obfuscation in public lists. Normalize hostnames to canonical ASCII
and compare complete labels. `peer.example` covers `chat.peer.example`,
while `notpeer.example` and `peer.example.other` remain independent.

Apply the strongest matching severity (`suspend`, then `silence`, then `noop`).
Combine `reject_media` and `reject_reports` across matching rules. This differs
from [selecting the longest match](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/domain_block.rb#L70-L78)
when a parent becomes stricter than an existing child. A child cannot weaken
its parent. Keep individual restrictions independent of both.

- `reject_media` prevents fetching or serving affected cached files.
  `reject_reports` drops incoming flags from that domain.
- A suspension stops federation with the domain and hides affected accounts.
  Check actor domains and delivery destinations. Enforce the committed rule
  for new requests, [search](search.md), feeds, streams and worker attempts
  before clearing any caches. Check again before publishing worker results.
- Evaluate rules once per distinct origin in a page. Queue bounded cleanup
  by rule ID and revision. Recheck that the rule still applies before each
  batch. Removal cannot recall already delivered messages or cached copies.

### Staff API and enforcement

Migration 0100 adds `/api/v1/admin/domain_blocks`. Each operation requires
a staff bearer token and a live `manage_domain` grant or instance
administration. A grant names a canonical domain exactly. Access to a
parent rule leaves a child's rule and notes private. Use the corresponding
parent scope or one of the following scopes.

- With `admin:read:domain_blocks`, GET the collection in descending ID
  order. The default `limit` is 100 and the maximum is 500. `max_id`
  and `since_id` are exclusive bounds. `min_id` takes the closest newer
  page and supersedes `since_id`. Follow the `Link` header for neighboring
  pages. Optional `q` finds granted rules containing a normalized domain
  fragment. Append `/{id}` for one rule. These reads include both comments
  and record the displayed rule IDs in the audit trail.
- GET `/preview?domain=chat.peer.example` under the same collection
  shows applicable rules within the staff member's grants, strongest
  first and then most specific. `count_follows=1` requires access to the
  queried domain itself. It counts active follow relationships from local
  accounts to remote actors on that domain and its subdomains. The preview
  records the rule IDs and any count it returns.
- With `admin:write:domain_blocks`, POST a domain and severity to create
  a rule. PUT changed fields to `/{id}` or DELETE that rule. A duplicate
  domain or stale optional `X-Domain-Revision` on PUT or DELETE returns
  409. Unknown IDs and missing target grants return 404. Creating or
  editing a rule that covers the local domain returns 422. A legacy rule
  covering it can still be lifted. A successful write returns comments
  when the bearer also has live read access to that rule.

For example, send
`{"domain":"peer.example","severity":"noop","reject_media":true}`.
Accept JSON or URL-encoded fields up to 16 KiB. Creation defaults to
`silence`. Optional `reject_media`, `reject_reports` and `obfuscate`
default to false. Limit `private_comment` and `public_comment` to 1,000
characters each. The entity includes the SHA-256 `digest` of the
canonical domain, plus Fedis's `revision` and `source`.
There is no public list or blocklist import. Each manual rule records
its creator and creation time. Changes record the moderator, rule ID,
domain, revision and settings without comments in the same transaction.
Recreation gets a new ID.

The account visibility view combines remote suspension with the stored
profile restriction. Domain silence uses the same discovery and follow
rules as individual silence. Check the actor and destination against
PostgreSQL and the transport's additional in-memory rules on each
attempt. A shared transaction lock orders local publication with rule
changes. Network work holds no policy lock. A request already transmitted
cannot be recalled.

Migration 0100 retires pre-upgrade disposable cache entries whose source
hashes have no domain metadata. New entries record both origins. A
`domain_cleanup` job examines up to 64 keys at a time for suspension or
media rejection. Each batch checks the current rule ID and revision and
commits its cursor with the cache deletions. The existing orphan sweep
collects unreferenced files. After lifting the rule, a newly permitted
request may fetch evicted media again. Deliveries and reports already
rejected under the rule stay lost. Other applicable rules stay in force.

## Spam controls

Limit request rates and sizes before costly processing. After authentication,
apply separate budgets per user, acting account and verified remote origin
for posts, follows, mentions and reports. Use expiring PostgreSQL counters
with conditional increments for limits shared across processes. Cap local
queues and reserve capacity for other origins. Return [`429` with `Retry-After`](https://www.rfc-editor.org/rfc/rfc6585.html#section-4)
for temporary rate limits. Measure contention before choosing window sizes.

Use repeated unsolicited mentions and duplicate content to prioritize
review and temporarily throttle distribution. Keep the reason and expiry.
Report volume alone must never suspend a target. Review imported blocklist
changes before applying them and preserve the source of each rule.

### Shared admission limits

Migration 0101 starts a 60-second window on the first attempt for each
key. Each local user and acting account can attempt 60 posts (including
edits and boosts), 40 follows (including tags) and 20 reports per window.
The same limits apply to authenticated remote senders. A verified host
shares four times each allowance across its senders. All signed inbox
submissions also consume a general allowance of 120 per sender and 480
per host before activity parsing. One host can occupy four of 16 service
slots after verification and 512 of 4096 queued inbox bodies.

Admission commits before publication, report evidence capture or durable
enqueue. Retries and failed operations consume attempts. Each class has
4096 partitions of at most 128 keys. A full partition rejects new keys
until expiry. Access reclaims expired rows in that partition. A disposable
PostgreSQL 19 pgbench run with eight clients doing 1000 conditional upserts
each averaged 10.8 ms per transaction on one key and 2.6 ms over 500 random
keys. These provisional windows keep the admitted rate per hot key well
below that synthetic throughput. They allow bursts at window boundaries.

Mention cost uses the larger of the number of literal @ characters and
the number of explicit recipients or remote Mention tags. Count distinct
remote to/cc addresses on the object, falling back to the envelope when
both fields are absent. Exclude Public and the sender’s followers collection.
For a QuoteRequest with an instrument URI, charge the inbox and post
allowances at admission. Charge mentions and the trimmed content digest
from the fetched Note before import. An over-limit instrument is discarded.
Allow 128 units
per user and actor, 512 per host. For open reports, authorized audited
reads include `priority_signals` with reasons and expiry. `mention_burst`
starts at 15 attempts containing mentions per actor and throttles after
30. `duplicate` starts at four attempts with the same trimmed text digest
per actor and throttles after eight. These are conservative indicators
of possible unsolicited contact. They cannot establish consent or prove
publication. Neither signal changes account state. Reviewers receive
neither fingerprints nor counts.

## Audit trail

Append an event with time, actor, target, action, reason code, linked case,
previous and new state and request ID. Record reversals as new events.
Fail the change if the event cannot be written. Exclude credentials,
comments, message bodies and evidence from the audit trail and application
logs. Restrict and record reads of the trail itself.

Migration 0091 records each `set_staff` call under the authenticated
database login. Use individual operator logins. A membership removal
records the acting owner before the appointment disappears. Each event
gets a database-generated request UUID. Grant snapshots include membership,
appointment time and ordered action and target pairs. Invalid nonnumeric
ID targets and domain targets with unexpected characters become null.
`post_action` and the `reverse_action` of a post name author, post, decision and kind.
`list_accounts` names the filters and found accounts, `read_account` the account.
`list_appeals` names the appeals whose messages the page had.
Staff decisions have no linked case.

Call `fedis.read_audit(token_digest, session_digest, user_id, event_id)`
with one credential. It returns null on denied or missing events and
records the inspecting user and event ID on success. Commit before
releasing the result to the caller. This assumes trusted application
transaction handling because a database client can roll back a read.
Neither runtime nor operator has direct table access.

`fedis.list_audit` serves the [Log](staff-workspace.md#reading-the-log).
It locks and checks the live staff bearer and appointment through `authorize_staff`.
Each row must match a `read_audit` grant on its stored `target_user_id` or the
instance administrator grant. Those IDs survive subject removal. One
`list_audit` event names the inspector and the exact IDs returned, including
an empty array for an empty page. The API releases the page only after the
inspection commits. Its projection exposes IDs, a timestamp, an action and
typed detail drawn from a fixed set of values. Full records remain in the
audit table and the separate export.

Keep table ownership separate from the application. Grant the decision
writer insert-only access to events. This protects history against ordinary
application writes. A database owner can still alter it. For independent
[tamper detection](https://cheatsheetseries.owasp.org/cheatsheets/Logging_Cheat_Sheet.html),
export events to separately controlled, write-once storage and monitor gaps.
Set retention and test restoration before promising audit guarantees.

### Audit recovery drill

Run `docs/experiments/audit-export.sh` with Docker. It creates two isolated
PostgreSQL 19 containers and destroys both and the private temporary files
on exit. Only use synthetic data. The source uses migration 0091's event
table and a dedicated SELECT login with statement logging. The archive has
its own owner. Its collector may read and append. The drill verifies denial
of UPDATE, DELETE and TRUNCATE on history. The host controls both servers
and local connections use trust inside each container. This tests role
separation, not protection against the host, archive administrator, forged
inserts or a compromised exporter. It provides no production WORM storage.

For one source and one collector, take a fresh full snapshot each run.
Compare every transferred event against its ID and SHA-256 digest of the
UTC JSON from a separate pass in the same snapshot. Require a final count.
Compare the resulting archive with the snapshot in both directions before
committing additions and a coverage receipt (verification time, count,
maximum ID) together. The maximum is diagnostic. Aborted transactions burn
IDs and earlier allocations can commit late. Keep the whole source history
for this method. Cost grows with history size. The digest checks transfer
consistency only. No check can recover an event removed before capture or
authenticate the source.

The drill cuts the stream before its footer, omits committed IDs 4–5,
checks that neither failure advances coverage, then replays twice without
duplicates. After restoring an older logical dump it detects missing IDs
4–7 and rejects different events under reused IDs. It compares all six
archived rows byte for byte before and after the restore and failed exports.

For a retained deployment, use a separate archive per instance and recovery
generation. Restrict and log reads on both sides. Retain immutable events,
receipts and reconciliation records for at least 365 days and through the
last dependent backup expiry and any holds. Review expiry before retiring
a sealed generation. Never prune an active generation. Schedule a fresh
capture every five minutes. Alert immediately on any failed run or range
mismatch and independently if no receipt arrives within ten minutes,
including at startup. Check the scheduler and capture time as well as receipt
time since replaying a stale file can renew a receipt on unchanged history.
The drill exercises synchronous errors only.

After rollback, fence writes and delivery, seal the old archive and compare
the restored snapshot against it by ID, request UUID and full event content.
Record the restore point, last verified coverage, missing, changed and
source-only IDs and any unverified tail in an independently retained incident
record. Investigate unexpected differences before reopening. Review later
revocations and restrictions and reapply necessary decisions through normal
audited controls before resuming service. Never replay audit rows as commands
or overwrite the old history. Start a new generation linked to that record,
verify a full baseline and record operator sign-off before lifting the fence.

## PostgreSQL 19 experiment

Run [`bash docs/experiments/moderation.sh`](experiments/moderation.sh) with
Docker. In three fresh databases the same checks passed.

- Eight sessions submitted 125 distinct synthetic flags each, all using
  the same set of IDs. Each run produced 125 reports. In 1,000 competing
  decision attempts per run, each report received one decision, one event
  and one job. A revoked grant and a stale revision prevented further action.
- The fixture allows decisions through a [restricted database function](https://www.postgresql.org/docs/19/sql-createfunction.html).
  Denying its writer permission to insert an audit event rolled back the
  decision. The application role lacked direct write access to the events.
- Forwarding checks covered opt-out, empty and duplicate destinations,
  unrelated servers, a restricted reply and access lost before delivery.
- With 10,000 accounts and one million posts, a single domain suspension
  reduced the eligible set from 999,900 to 500,000 without rewriting posts.
  Removing it restored 999,900. One account remained suspended and the
  child domain retained its media restriction.

The fixture starts with verified identities and normalized domains. Next,
test actual client and admin requests and signed `Flag` exchanges with
Mastodon v5.0.4. Race an appeal with deletion and a domain change with
queued delivery. Measure the effect of a report burst on ordinary traffic.
