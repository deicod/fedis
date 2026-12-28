# ActivityPub federation

## Decision

Keep ActivityPub at the edge of the [Rust backend](architecture.md).
The federation module authenticates requests and translates activities into
operations on accounts, follows and posts. Those features enforce ownership
and visibility. PostgreSQL holds accepted work and delivery progress.

## Finding an account

1. A search for `@jo@social.example` starts with [WebFinger](https://docs.joinmastodon.org/spec/webfinger/#mastodons-requirements-for-webfinger)
   at `https://social.example/.well-known/webfinger?resource=acct:jo@social.example`.
   Select the `self` link by its ActivityPub media type. If the canonical account differs,
   verify that its WebFinger record identifies the same actor.
2. Resolve the [actor](https://www.w3.org/TR/activitypub/#actor-objects)
   and validate its ID, key ownership and endpoints. Use the full actor URI
   as identity. Cache the handle, keys and inbox URLs as changeable data.
   A handle reassigned to a new actor never inherits the old actor's rights.
3. Serve local actors, keys, inboxes, outboxes, follower collections and
   posts at stable HTTPS URLs. Publish an individual inbox per actor and a
   shared inbox for the instance. Support both [ActivityStreams media types](https://www.w3.org/TR/activitypub/#server-to-server-interactions).
   Return only objects the requester may read. Keep restricted responses
   out of shared caches. A signed fetch by an instance actor grants no
   follower or direct-message access on behalf of its users.

For local discovery, `GET /.well-known/webfinger` accepts a single
`resource=acct:<handle>@<stored-domain>` using the [canonical handle](accounts.md#provisioning-synthetic-profiles).
A user handle must uniquely identify an unsuspended local account with at
least one active member. When actor routes are enabled on a dotted domain,
`acct:<stored-domain>@<stored-domain>` identifies the instance Application
at `https://<stored-domain>/actor`. This lets a peer confirm the signing
identity during the first profile lookup. WebFinger checks actor eligibility
without generating a key. Serve the subject and an
`application/activity+json` self link from the reserved actor URI. A profile
also has a link to its [page](web-client.md#addresses), and both addresses are
its aliases. If the instance offers the [web client](web-client.md#delivery), the answer has two templates that lead to
[`/authorize_interaction`](web-client.md#arriving-from-another-server), one for `http://ostatus.org/schema/1.0/subscribe` and one for
`https://w3id.org/fep/3b86/Object`. Mastodon's page reads them in the visitor's
browser, so WebFinger allows every origin, as [RFC 7033](https://www.rfc-editor.org/rfc/rfc7033#section-5) requires.
Unknown, inactive and nonlocal handles return an empty 404 without
contacting a peer. Renaming a handle changes the subject but preserves
the actor URI.

The internal `actors::document` lookup takes the full URI. A local
`Person` must still resolve through WebFinger under its current handle.
The instance `Application` uses `https://<stored-domain>/actor` without
a login. Each actor has its own `#main-key`, inbox and collections. They
share `https://<stored-domain>/inbox`. Publish the local account's lock
setting as `manuallyApprovesFollowers`. Include the display name, escaped
bio, public fields, avatar, header, discovery and indexing preferences.
Saving public profile changes queues one signed Person Update per account
and transaction for eligible remote followers. Its object uses the same
public profile as a fresh actor lookup. Private defaults stay local.

On first lookup, store an RSA-3072 private key as PKCS#8 encrypted with
XChaCha20-Poly1305 under a dedicated random 32-byte application secret.
The first 24 bytes are the random nonce. Authenticate the full actor URI
as associated data. Back up the secret separately from PostgreSQL and use
the same secret across processes and restarts. A failed decryption must
never replace a key. Set `FEDIS_ACTOR_KEY` to this secret encoded as 64 hex
digits. Omitting it disables actor, Note and inbox routes and leaves
deliveries pending. An invalid key encoding prevents worker and HTTP
startup. An unsupported fetch mode prevents HTTP startup.

With the key configured, `FEDIS_AUTHORIZED_FETCH=actors` (the default)
requires signatures on actor and Note GETs. The same documents answer at the
[pages](web-client.md#addresses) of local profiles and posts. Set it to `none` to permit
unsigned actor and public or unlisted Note reads. In either mode, invalid proofs
return 401. Require the exact stored Host and preserve the original path
and query at the HTTPS proxy. Actor responses use `application/activity+json`
and `Cache-Control: no-store`. Both personal and shared inboxes require
signed POSTs. A 202 acknowledges only [durable receipt](#receiving-an-activity).

The v5.0.4 [WebFinger fixture](https://github.com/mastodon/mastodon/blob/v5.0.4/spec/fixtures/requests/activitypub-webfinger.txt)
contains three `self` links. The ActivityPub link is the second. Both the
single-type and [multiple-type actor fixtures](https://github.com/mastodon/mastodon/blob/v5.0.4/spec/services/resolve_account_service_spec.rb#L165-L194)
resolve to the same `Person`, key owner and inboxes. Reject an actor with
[no individual inbox](https://github.com/mastodon/mastodon/blob/v5.0.4/app/services/activitypub/process_account_service.rb#L22-L25).

For remote discovery, `outbound::discovery::resolve` accepts a
`name@host` and returns the reserved numeric account ID. If the subject
changes, require the canonical WebFinger record to agree on both subject
and full actor URI. Reject conflicting ActivityPub links. Initially require
canonical HTTPS actor URLs on the account domain at the default port,
same-origin inboxes and one actor-owned RSA public key identified by a
fragment on the actor URL. Also accept the exact GoToSocial key path
`/users/{username}/main-key` on a matching actor during discovery. Keep
paths and query strings intact. Delegated actor hosts and cross-origin
inboxes remain unsupported.

Migration 0035 stores the current handle, public key and inboxes in
`fedis.remote_actors`. Handle reassignment clears the old lookup while
keeping the previous account and its grants bound to the original URI.
Suspended and retired accounts cannot be revived by refreshing a document.
The caller supplies a local signer for a signed actor GET. For incoming
requests, fetch the key owner's full actor URI with the instance signer.
This lookup validates the document without claiming a handle or creating
an account. Two peers that require signatures to fetch even their instance
keys may need prior discovery to establish trust.

### Remote profile views

An explicit account resolution or a profile read by local ID may refresh
the public Mastodon account card at the verified origin. Require the exact
actor URI and local username. Keep the local ID and relationship state.
Ordinary searches and lookups use cached data only. Refresh successful
cards after five minutes and expire them after one day. Serve profile
images through the local media policy, the sandboxed image decoder and the
[disposable cache](media.md#pictures).

Status authors, including boosts and shallow quotes, carry the public
card with local image URLs. When importing a missing boosted original,
look up the author's profile at its verified origin. A failed profile
lookup does not reject the post. Concurrent profile and outbox requests
wait for the shared origin connection within their existing deadlines.

Timeline reads never issue a separate profile request to a peer. A public
status or previously imported reply can fill a missing or expired card
from its origin's status or context response. Require the exact status
and actor URIs and the verified handle. Ignore accounts repeated by
another server and preserve fresh profiles. After one day, omit expired
text and counts. Local follows and posts are no substitute for the counts of
a remote person, so an account without a cached card has none.
A card keeps up to eight profile fields as text. Fedis has not
checked their links, so `verified_at` stays null. A verified author without cached details can still have
a local avatar URL. The image route checks the current profile and media
policy before fetching a picture. Sensitive accounts omit both images.

For authenticated home, list and single-status reads, request public
Mastodon metadata for at most 40 public posts per origin on four origins
within 1.2 seconds. Apply the same budget to public HTTPS links on
authenticated profile timelines and across the visible ancestors and replies
of an authenticated thread read. Split each origin's requests into batches
of at most 20 IDs to respect Mastodon's statuses index limit. Concurrent
readers can wait for an in-flight lookup within the same deadline. Anonymous
profile, status and thread reads reuse cached metadata only.
Verify the URI, numeric ID and account URI for each batch. Use the
larger of each local and origin count to avoid counting the same reaction
twice. Cache results in memory for two minutes and back off misses for
30 seconds. Only display link cards for HTTPS links in the visible post.
Cards without a preview image carry `image: null`. For cards with an image,
the local preview endpoint can renew the metadata and rechecks visibility
and media policy. Never embed remote HTML or use a client-supplied image URL.

An authenticated context read may spend six seconds finding public and
unlisted replies to a visible public remote status. Use the origin's context
as hints for up to 16 missing replies among the first 64 descendants.
Fetch the Create for Mastodon status URIs with a signed GET. For GoToSocial
ULIDs and Misskey `/notes/` URIs, fetch the standalone Note and require an
author at the same origin. Wrap the Note for the importer using its own
addressing and a synthetic activity ID. Verify the author via WebFinger and
require the exact parent in the visible thread. When the actor's WebFinger
returns a handle on another domain, confirm that handle and actor on that
domain too. Reuse an author verified during the lookup and fill profile cards
after importing the replies. Preserve unlisted visibility when Public is in
`cc` only. Import only public and unlisted replies with verified authors.
Keep stored replies available if a peer is offline. Return the bounded
visible descendants depth first so that each branch stays together.

Authenticated account timelines can fetch the first Mastodon outbox page
and older pages with the instance signature. A local `max_id` must identify
a readable public or unlisted status by that actor. Derive the remote cursor
from its URI, including the wrapper URI for a boost. Construct the URL on the
verified actor origin. Never forward a user token or follow an arbitrary page
link. Cache attempts by account, cursor and filter for two minutes. A request
has ten seconds and can inspect up to three pages of 20 activities when
earlier pages yield nothing. Anonymous, pinned and newer-page requests
read local data only.

Import public and unlisted Notes from these pages, replies included, whichever
part of the profile asks. Refuse other audiences and posts addressed to local
people. Store the HTTPS address of a parent without fetching it and refuse
replies that name it in any other way. A reply to an unknown post shows no
parent and stays out of the posts without replies.
"Posts" and "With replies" search separately, because a page of replies ends
the search for one and not for the other. Migration 0138 keeps how far a search
came if it found no match in three pages, in time or before the peer failed.
The empty page then has links that go on from there. At the end of the outbox
it has none.

For a public Announce, use a stored public original or fetch the original
Mastodon Create independently at its origin. Verify its author and WebFinger
binding. The original can be a reply. Ignore inline content and unavailable or
restricted originals.
Check blocks, suspensions, tombstones and prior Undo activities before
creating a wrapper. Local IDs retain their sequence suffix. For whole-second
publication times, recover the millisecond from a matching Mastodon status
URI within the same second. Historical imports suppress live events and
notification jobs. Featured tags, familiar followers and pinned posts
return empty collections until Fedis supports them.

## Receiving an activity

Consider Jo editing a remote note that Alex follows. The HTTP signature
identifies who sent the request. Fedis must also establish who authored
the activity and whether that actor owns the note.

1. **Limit work first.** Apply domain policy, rate limits, a deadline and
   size limits while reading the body. Bound JSON nesting and collection
   traversal. Resolve supported JSON-LD contexts locally. Never let a document
   initiate arbitrary context fetches.
2. **Verify the request.** Require signed inbox POSTs. Validate the signature,
   timestamp, covered method and full request target, destination and digest
   of the received body. Bind the key to its verified actor. On possible
   rotation, allow one rate-limited refresh shared by concurrent requests.
   Never hold a database transaction during remote I/O.
3. **Establish authorship.** For direct delivery, match the signer to the
   activity's `actor`. For [forwarded activities](https://github.com/mastodon/mastodon/blob/v5.0.4/app/services/activitypub/process_activity_service.rb#L42-L89),
   require independent proof from the original actor. Process only the
   verified document. Until a proof format is supported, leave the forwarded
   activity unapplied. A signed `Announce` authorizes the boost alone.
4. **Accept durably.** Store the verified envelope, delivery context and
   [pending work](jobs.md) in one transaction. Return [HTTP 202](https://www.rfc-editor.org/rfc/rfc9110.html#section-15.3.3)
   after commit. If storage is unavailable, return a retryable failure.
   Mastodon v5.0.4 also [queues incoming work](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/activitypub/inboxes_controller.rb#L6-L17).
   Bound retention of raw bodies and keep private content out of logs.
5. **Apply the operation.** Recheck policy and permissions. Commit domain
   changes, recipient effects, [live events](streaming.md) and job completion
   together. Sanitize [remote HTML](posts.md#what-goes-in-a-post) before
   exposing it. Unknown activity types must have no domain side effects.

Migration 0037 stores the HTTP sender, key ID, full signed destination
and exact body (including addressing) in private `fedis.inbox` rows.
`fedis.accept_inbox` checks personal destinations against current local
actors and enqueues one `inbox` job per delivery. Return 503 on storage
failure or when 4,096 envelopes are pending. Migration 0095 routes
[Flags](moderation.md#federated-reports) to the federation worker's
`incoming_flag` queue. [Migration 0102](../migrations/0102_incoming_notes.sql)
routes new and pending Creates with an embedded Note and string `content`
to `incoming_note`. This lets the ordinary worker claim them by due time
even behind a backlog of other activities. Migration 0122 adds
[production dispatch](jobs.md) for follows, reactions, Undo, Questions,
ballots and post Updates. Only direct deliveries with matching authors
proceed. For a first contact, independently verify the signed sender's
actor document and WebFinger binding before importing an account.
Reconcile ambiguous Updates using a signed read from the stored object
URI. Protected posts require an eligible local reader from stored grants
or active follows. An unverified forward cannot trigger that fetch.

Without a signing key, `fedis.apply_incoming_note` calls `fedis.import_note`
and removes the raw envelope, including on a terminal rejection. A lost
lease or SQL error rolls back both effects and leaves the job for retry.
Authorship, replay handling and recipient authorization remain separate
from admission.

Accept the two ActivityStreams media types and literal compact field
names only. Ignore contexts without resolving URLs or expanding aliases.
Require a supported activity type, string ID and actor, and a string or
embedded object. Flags also accept an array of 1–21 references.
Reject duplicate keys, nesting reaching 128 containers
and bodies with over 8,192 opening braces, opening brackets and commas
combined, including inside strings. These limits apply before any
interpretation of activity semantics.

### Request signatures and remote fetches

Support verification of [RFC 9421 HTTP Message Signatures](https://docs.joinmastodon.org/spec/security/#http-message-signatures)
and [Mastodon's earlier HTTP signature format](https://docs.joinmastodon.org/spec/security/#http-signatures)
with maintained libraries. Mastodon v5.0.4 [sends the earlier format first](https://github.com/mastodon/mastodon/blob/v5.0.4/app/lib/request.rb#L132-L143)
and can retry with RFC 9421. Prefer RFC 9421 when sending to supported peers.
Require signed `Content-Digest` or `Digest` as appropriate for inbox POSTs.
Reject ambiguous or invalid signatures. Never retry unsigned. Sign outgoing
ActivityPub reads and writes with the appropriate local actor's key.

Incoming verification accepts a single signature in the canonical
serialization supported by `actpub-httpsig`. Require Cavage coverage of
Host, Date and (request-target), or RFC 9421 coverage of @method and
@target-uri with a signed creation time. Allow five minutes past and
one minute future. POSTs must also cover the matching SHA-256 digest.
Reject duplicate headers and conflicting formats. Admit 16 requests per
process, each with a 15-second deadline, 32 KiB of headers, an 8 KiB
request target and at most 1 MiB of POST data. GETs require empty bodies.

Fedis sends `User-Agent: Fedis/<version>` on outgoing HTTPS requests.
For a signed `GET /actor`, also accept the [GoToSocial key ID
format](https://docs.gotosocial.org/en/v0.22.3/federation/http_signatures/)
`https://host/users/name/main-key`. The peer may be waiting for our instance
key before it can return a Note or full actor. Fetch the short key document
with a signed GET in the reserved verification slot. Check the exact actor,
username, key ID, key owner and RSA key, then verify the original signature.
Keep these temporary keys separate from full actor lookups. They cannot
create accounts, replace stored keys, or authorize inbox, user or Note requests.
All other incoming requests still require a fragment key ID.

Migration 0036 limits reuse of a discovered key to one hour. On expiry
or signature mismatch, coordinate one signed actor lookup per actor URI
per minute in the serving process. Keep up to 512 entries including
failed attempts. First contacts use a temporary key and can refresh
once on rotation. Compare the exact key ID, actor ID and owner and
verify the request against the returned key before replacing a stored
key. Compare and swap the previous binding to preserve concurrent
discoveries. Suspended and retired identities remain ineligible.

Use one [outbound request policy](https://cheatsheetseries.owasp.org/cheatsheets/Server_Side_Request_Forgery_Prevention_Cheat_Sheet.html)
for WebFinger, actors, keys, objects, media and deliveries. Require HTTPS,
verify TLS for the requested host and reject credentials in URLs. Check
IPv4 and IPv6 destinations, exclude private, local, reserved and metadata
addresses and connect only to a validated address. Recheck every permitted
redirect on reads. Never automatically redirect a signed inbox POST.
Bound response bytes after decompression, concurrent requests and time per
origin. Reserve capacity for healthy peers.

Share one `outbound::Transport` across workers. It admits 16 requests in
total and returns `Busy` instead of queuing. Each HTTPS origin can have
one regular request and one signed sender key lookup in flight. A peer
may request our actor before answering a profile lookup. Verifying that
request can require fetching the peer's key from the same origin. Both
requests count toward the shared limit. A 10-second
deadline covers resolution through body decoding, including up to three
redirects for unsigned reads. Blocking DNS or decoding keeps its slot
until it finishes even if the caller times out. Signed reads, [media
fetches](media.md#remote-cache) and all POSTs reject redirects. Load an `actors::Signer` for the authorized local
actor using the same wrapping secret as its document. Pass that signer to
`discovery::resolve` or to `Request::Post` with the original activity bytes.
Before sharing the transport, call `Transport::set_signature_format` for
known destination origins (including port). Choose `SignatureFormat::Rfc9421`
when supported or `SignatureFormat::Cavage` for legacy peers. A configured
origin gets one attempt. For unknown origins, follow Mastodon v5.0.4 and
try Cavage first, then RFC 9421 once on HTTP 400 or 401 within the same
deadline. Each attempt repeats destination checks. No response populates
the configuration. Connection failures and lost responses return to the
caller without negotiation.

The transport uses `actpub-httpsig` on each attempt. Cavage covers Host,
Date and the request target. RFC 9421 covers the method, full HTTPS target
URI and Date with a signed creation time. POSTs also sign Content-Type
and the SHA-256 Digest (Cavage) or Content-Digest (RFC 9421). Delivery
retries must reuse the activity URI and bytes. Attempts within the same
second can have identical signatures.

Discovery, delivery and the incoming service bind the transport to the
instance pool for [staff-managed rules](moderation.md#domain-rules).
A standalone `Transport::new` only knows the supplied in-memory policy.
For each hop, check both domains and resolve the absolute DNS name.
Reject the whole answer if any address is forbidden. Exclude special
ranges from the IANA [IPv4](https://www.iana.org/assignments/iana-ipv4-special-registry/)
and [IPv6](https://www.iana.org/assignments/iana-ipv6-special-registry/)
registries and the [Azure platform address](https://learn.microsoft.com/en-us/azure/virtual-network/what-is-ip-address-168-63-129-16).
Limit IPv6 to global unicast in `2000::/3`. Open a fresh HTTP/1.1 connection
to the first approved address with the URL host for TLS and HTTP. Enforce
1 MiB each for POST bodies, received body bytes and decoded output.
Profile image GETs allow up to 2 MiB each before and after decompression
under the same destination policy. Accept identity or a single gzip member.

## Who can change what

Use separate [activity and object URIs](identifiers.md#one-post-on-two-servers).
Preserve fragments. Verify authority over new IDs before recording them.
For notes, require an origin consistent with the actor and a matching
`attributedTo`. A remote actor cannot claim a local URI.

| Incoming activity | Required check and effect |
| --- | --- |
| `Follow` | Target a local actor. Record a pending request for a locked profile. Send `Accept` or `Reject` according to the owner's decision and policy. |
| [`QuoteRequest`](posts.md#remote-quote-requests-in-m7-06) | Verify the requester, commentary and local target. Apply the target's policy and return the decision to the requester. |
| `Accept` or `Reject` of a follow | Match the target actor and the exact outstanding `Follow`. A delayed reply cannot approve a later request. |
| `Create` | Store the note once. Determine the [audience](posts.md#who-can-read-a-post) from verified addressing. A mention in the text grants no access. |
| [`Update`](https://www.w3.org/TR/activitypub/#update-activity-inbox) | Require the stored author and the same object URI. Reject changes of author and stale edits. Reconcile ambiguous versions with the origin before replacing content. |
| [`Delete`](https://www.w3.org/TR/activitypub/#delete-activity-inbox) | Require the stored author for a known note. Hide it and dependent boosts. Retain a minimal deletion marker. |
| `Like` or `Announce` | Check access to the target and permission for the interaction. Resolve the original separately when necessary. |
| `Flag` | Apply [report policy](moderation.md#federated-reports) and verify the target of each reference. A report can request local review only. |
| [`Undo`](https://www.w3.org/TR/activitypub/#undo-activity-outbox) | Match the original activity ID and actor. Reverse only that operation. |

Serialize changes to one object URI, including the first insertion. If a
`Delete` arrives first, record the verified actor and URI together without
assigning ownership. Suppress later creates or edits for that pair. An
`Update` arriving before creation waits for the original or an authoritative
fetch. Network arrival time cannot determine which version wins.

Deduplicate [inbox activities](https://www.w3.org/TR/activitypub/#inbox) by
activity URI. Keep a separate record of independently verified recipient
effects. The [same note can arrive at another personal inbox](https://github.com/mastodon/mastodon/blob/v5.0.4/app/lib/activitypub/activity/create.rb#L34-L44).
Add a newly authorized recipient once, without reapplying the post. A
signed personal inbox target from the original author can identify a
silent recipient. Apply [limited visibility](posts.md#who-can-read-a-post)
to otherwise direct content in this case. Never infer recipients from a
shared inbox URL. Reject conflicting reuse of an activity ID before
applying any new effect.

Migration 0038 provides `fedis.record_create(work_id)` for a leased inbox
transaction. It compares PostgreSQL JSONB fingerprints of the full Create
and of the Note with its addressing. It supports literal `to` and `cc`
lists of up to 256 URIs each. If both layers provide addressing they must
agree. Shared deliveries record only explicit local actors. A personal
delivery records its live local target and can narrow the classification
from direct to limited when the target is silent. The receipt alone grants
no read.

Migration 0045 adds `fedis.import_note(work_id)` for the same transaction.
It requires a cached remote author, calls `record_create` and returns a
local status ID or NULL on rejection. Only an exact actor URI followed
by `/followers` identifies the supported followers collection. A silent
personal delivery of that collection does not add a permanent grant.
Direct and limited imports use verified recipient effects. A replay may
add a new recipient but cannot replace content or restore a deleted row.

For verified text Updates, `outbound::discovery::reconcile_update` takes
an inbox work ID and a local signer for origin reads. Migration 0046
serializes changes on the imported Note and checks the stored author and
normalized Create addressing. [Other names](#names-and-edits-in-m12-02a) may
change that addressing. It never writes recipient grants. Older
timestamps and previously applied activity IDs cannot replace the text.
A missing Create returns `Retry`. A missing or tied timestamp requires a
signed GET of the exact object and matching Note JSON apart from
`@context`. A generation check protects the gap during that read.
Origin read errors leave the current post intact. An accepted text change
archives the prior version under the existing 64-version limit. Imports
without a recoverable original Create receipt need a verified Create replay
to establish addressing. Production Update dispatch remains open.

For text Notes up to 64 KiB of HTML, Fedis strips tags for readability
and escapes remaining angle brackets inside a fixed paragraph. Character
references stay in text. This discards links and formatting and can retain
text from malformed markup. The local composition source is NULL. Both
URI and URL use the verified object URI. A separate local ID uses the
publication time when suitable and receipt time otherwise, with the
[same bounded suffix allocation](identifiers.md#importing-the-same-object-twice)
as local writes.

Migration 0042 uses the same relationship lock and generation for local
requests to cached remote actors. Each new request queues a unique Follow
to the personal inbox. Only the current pending generation can be sent.
Withdrawal removes access immediately and queues an Undo embedding the
original Follow. Mastodon v5.0.4 [handles Undo by account pair](https://github.com/mastodon/mastodon/blob/v5.0.4/app/lib/activitypub/activity/undo.rb).
Suppress old Undo retries once a newer request has been attempted.

Call `fedis.record_follow_decision(work_id)` inside the inbox lease transaction.
The verified sender must be the followed actor. The decision must identify
the pending Follow by URI or embed its matching ID, type, actor and object.
The Follow identifies the recipient even at a shared inbox. A personal inbox
must also match that recipient. Applied decisions share the activity ID
registry with Creates.

Migration 0043 adds `fedis.record_follow(work_id)` for verified inbox
receipts in the same lease transaction. A Follow names a local actor by URI.
A locked profile uses the [existing decision endpoints](accounts.md#individual-permissions).
An unlocked profile accepts immediately. Each decision queues a stable reply
embedding the original Follow ID, actor and target. The delivery worker signs
each HTTP attempt as the local actor and checks the current generation,
relationship, blocks and personal inbox before sending.

[Removing a follower](accounts.md#individual-permissions) and blocking somebody send a
`Reject` with the original Follow, even if an `Accept` went out earlier. It is a second row in
`fedis.deliveries` for the same follow, marked with `removal` (migration 0149). An `Accept`
that is still waiting is dropped then. A newer follow by the same person cancels a late
`Reject`. Fedis sends neither `Block` nor its `Undo`.

An Undo can identify the Follow by URI or embed its matching fields. It
withdraws only the sender's matching generation. An early Undo records the
sender and reference without claiming the Follow URI. A personal inbox or
embedded target limits that cancellation to the named local account.

### Reactions in M7-05a

Run `fedis.record_reaction(work)` under the inbox lease for a signed
Like, Announce or corresponding Undo. Migration 0061 accepts URI targets
already stored as original posts. A Like needs a readable local Note.
An Announce needs a public or unlisted original and the public collection
in `to` or `cc`. Keep the wrapper unlisted if either layer is unlisted.
A personal delivery must go to the original author or, for Announce, a
local follower of the sender. A shared receipt needs the same local interest.
Never import embedded original content from an Announce.

For a missing original, migration 0124 requires an active local follower
of the announcing account before attempting discovery. Sign a GET to
the canonical Mastodon status activity URL. Verify the original actor
and WebFinger binding separately. Require a matching Create with a Note
or Question and public or unlisted addressing on both layers. Recheck
the receipt, follower and domain rules when the worker returns. Commit
the historical original and the boost together. Only the boost generates
a live event or alert. An unsupported status path cannot trigger a fetch.

Use the activity URI on the favourite or as the wrapper's object URI.
An Undo references that exact URI and sender. An embedded reference must
also match the type and original. Remember an early withdrawal for that
actor and destination without claiming the referenced ID. The activity
registry prevents a replay from restoring a retired reaction.

Send a local favourite on a remote Note to its author's personal inbox.
Check the relationship ID and current access again before sending. As
[Mastodon removes Likes by account and post](https://github.com/mastodon/mastodon/blob/v5.0.4/app/lib/activitypub/activity/undo.rb),
suppress a delayed Undo after a newer Like was attempted. Send a local
Announce to the original remote author and eligible remote followers
using [post expansion](#sending-a-post). Recheck the author and visibility
of the original separately at delivery. On withdrawal, use the Delete
destination walk to send an Undo embedding the Announce. For each
actor, original and inbox, hold a new Announce until every preceding
withdrawal reaches a terminal delivery outcome. This also covers an Undo
still awaiting expansion. Other ready deliveries to that inbox can proceed.
As with other activities, exhausted retries leave remote state uncertain.

### Polls in M7-08

Migration 0064 uses the post URI for a Question. It carries two to four
ordered Note options under `oneOf` or `anyOf`, with `name` and a replies
Collection per option. Use `closed` or `endTime` for expiry. Omit
`totalItems` for hidden choices until expiry. Never export personal votes.
The same author, audience, replay and origin checks apply as for Notes.
An authenticated tally refresh replaces counts without creating a text
revision. Changed choices, order or mode replace the local poll ID.
A replay of the original Create cannot overwrite newer totals.

### Poll ballots in M7-08a

Mastodon v5.0.4's
[VoteSerializer](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/activitypub/vote_serializer.rb)
addresses a Create and its Note to the author. The Note names the choice
and uses the status URI as `inReplyTo`. Neither a version nor a timestamp
identifies the poll generation. Matching a retained option by name alone
could apply an old ballot to a replacement.

Migration 0065 adds `fedis.record_vote(work)` for verified inbox Creates.
Require a remote actor with current read access, a live local Question
and the author's address on both layers. Reuse the Create identity checks
without importing a post. Under the parent and poll locks, reject expired
polls and receipts older than this poll. Reject names present in **any**
archived poll with a different ID on this post. After replacing red/green
with red/blue, a new blue Note can count. A red Note cannot, even if it
carries a new ID. A mode-only change makes all retained names ambiguous.
Single-choice ballots are final. For multiple choices, each distinct
Note can add one new index to the same account's ballot.

For a remote Question, `fedis.vote` queues one Create per choice to the
author's personal inbox. The delivery ID fixes the two wire IDs. A
replacement cascades through `ballots` and `vote_notes` and invalidates
pending sends, including retained names. Recheck the live poll, expiry,
audience, blocks and destination before sending. A peer can still change
its poll after the final check or before Fedis learns of an edit. Only
the receiving authority can reject an ambiguous Note already in flight.

For visible totals on local polls, coalesce votes into the existing
expansion job. Walk the publication snapshot in pages of 64, also
including voters on public and unlisted posts. Each Update uses the
current event and total as its identity. Skip superseded sends. At expiry
send a distinct final Question Update with `closed` and the final totals,
including hidden totals and polls with no votes. Schedule existing open
local polls on upgrade. The ordinary delivery and deletion checks still
apply. For remote totals,
use authenticated Question Updates with signed origin reconciliation
when the timestamp is ambiguous. A tally without an edit timestamp
preserves the known publication or edit time.

## Sending a post

Save the activity ID, version and audience with the post. Expand eligible
remote recipients in batches. Group follower deliveries by the exact
advertised [`sharedInbox` URL](https://www.w3.org/TR/activitypub/#shared-inbox-delivery).
Use personal inboxes for other followers and for direct or limited messages.
Resolve blind recipients before removing `bto` and `bcc` from wire payloads.
Never expand a restricted audience on retry.

Migration 0039 captures a local Create at the first post event. Its URI
is the object URI plus `/activity`. Explicit grants (including blind ones)
must be resolved into post recipients before recording the event. They
always use personal inboxes. `outbound::wire_payload` removes blind fields
recursively before serialization. The public API accepts [recipients on other
servers](#private-recipients-in-m12-02) since migration 0144.

Migration 0121 routes a new public or unlisted reply to the personal
inbox of the author of its public or unlisted remote parent, even without
a follow. The parent determines the recipient. A matching qualified
`@user@host` in the reply also adds a Mention tag and the actor URI to
`cc` on both the activity and its object. Without that handle the route
stays silent.

Migration 0127 also recognizes up to 16 distinct, fully qualified remote
handles in the text of each new public or unlisted post or edit. Confirm
unknown handles through WebFinger and actor discovery before expansion.
Each eligible mention gets a personal delivery, a Mention tag and a
`cc` entry. Removing a mention on edit keeps a silent route for the
existing copy. Text never grants access to a restricted post. The
migration does not replay old posts. [Local names](posts.md#names-in-m12-01) add
neither a tag nor a delivery, except for the tags of a [direct
post](#private-recipients-in-m12-02).

Migration 0044 freezes the Create and embedded Note at publication. Both
use the same UTC publication time and addressing. A followers-only post
names only the actor's `/followers` collection in `to` and leaves `cc` empty.
Public posts put the public collection in `to` and followers in `cc`.
Unlisted posts reverse those fields. Direct posts name their visible
[recipients](#private-recipients-in-m12-02) in `to`. An edit or deletion clears the stale payload.
Migration 0046 freezes a local Update at each subsequent edit with a
distinct `/updates/{version}` activity URI. It inherits the previous event's
explicit grants, publication snapshot and upper follower ID. Following
after publication alone does not qualify an account for an edit.

Migration 0123 also reaches remote accounts with evidence of a copy
of a public or unlisted post. Count current favourites, boosts, replies,
accepted quote relationships and remote poll participants. Resolve the
same shared inbox only once. Keep these delivery routes out of the
object's addressing, mentions and access grants. Recheck the relationship,
endpoint, blocks and suspensions before sending an edit. Followers-only
and direct posts retain their original audience rules.

Migration 0047 queues a content-free Delete with a stable `/delete` URI.
Expansion walks 64 deliveries at a time per prior version, deduplicating
by exact inbox across versions. A lost acknowledgement or a subsequent
unfollow does not remove a destination. The post version check stops
content sends immediately and expansion marks pending attempts cancelled.
Delivery still uses the signed transport and its destination checks.

After walking prior deliveries, expand any additional contacts in pages
of 64 using the original publication's visibility. A contact can receive
a Tombstone even if Fedis never sent a Create or Update there. Poll
replacement and deletion can erase ballots before expansion. Keep only
post and account IDs for public poll routing and remove those rows as
deletion advances. Upgrading does not replay old edits or deletions.

For incoming Deletes, `fedis.delete_note(work)` reads the authenticated
receipt. It serializes with Create and Update on the object URI and stores
a marker keyed by remote account and URI. A known post loses its content,
history and recipients in the same transaction. An early marker grants no
ownership and only suppresses that author's later retries.

`GET /users/{name}/statuses/{id}` looks up the exact permanent Note URI.
`fedis.read_note` returns the current version using the verified signer's
actor URI, live follows, explicit recipients, blocks and suspensions in one
snapshot. A valid signature from another actor on a follower's server
conveys no follower rights. Return 404 for absent or hidden Notes and
`Cache-Control: no-store` on both successful and denied reads.

The event stores a PostgreSQL snapshot and an upper follower ID to avoid
copying every follower at publication. Each follow activation records its
top-level transaction ID. Expansion requires an active edge whose activation
was visible in the snapshot. Withdrawal and reapproval cannot restore that
eligibility. Senders must recheck the original grants, current block state,
exact endpoint and post version for the recipients behind each delivery.

The [delivery queue](jobs.md#keeping-slow-peers-isolated) schedules by origin
and deduplicates sends by activity and inbox. Sign each attempt afresh with
the same activity ID. A successful response records acceptance by the peer.
After a local deletion, cancel obsolete content and send a separate `Delete`
to destinations that may have received it. Fedis cannot guarantee removal
of copies already held by remote servers.

### Private recipients in M12-02

A direct Note names all its recipients in `to`, each with a Mention tag, including
those on this server. Everybody can answer everybody. `cc` stays empty. Each person
elsewhere gets a delivery to their personal inbox, so an unreachable server holds up
nobody else.

A private post keeps its followers collection in `to`. Its recipients elsewhere are
silent until the text [names them](posts.md#names-in-m12-01). An inbox alone does not tell
the receiver who may read such a post. Mastodon v5.0.4 [looks up the owner](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/activitypub/inboxes_controller.rb#L38-L40)
only for `/users/{name}/inbox`, while new accounts have `/ap/users/{id}/inbox`. Fedis grants
nothing for it [either](#receiving-an-activity). All copies for the server of a recipient
therefore name that person in `cc`. Copies for other servers do not. A signed read of
the Note returns what the server of the signer received.

These addresses stay as published. Fedis before migration 0145 drops an Update whose
addresses differ from the Create, so an edit never changes them. A later block or
suspension stops the delivery to that person. A copy for somebody else on the same
server still names them.

A direct reply sends `inReplyTo` for a protected parent if every recipient elsewhere
wrote or received that parent. Otherwise the parent stays unnamed, and the reply starts a
new thread there. For this check `incoming_notes.addressees` keeps the addresses of
incoming protected Notes until they are deleted. An edit replaces them. Notes from
before migration 0144 have none, so only their author counts.

### Names and edits in M12-02a

`incoming_notes.named` keeps the links in the Mention tags of the current version. That is
apart from the recipients, so a tag reaches neither access nor alerts nor the search.
Only an exact actor URI leads to an account. `fedis.status_mentions` looks it up for each
reader and [leaves out](posts.md#names-in-remote-posts-in-m12-02a) accounts without a
confirmed handle, because an answer to such a handle could reach somebody else.

Mastodon v5.0.4 [addresses everybody a post names](https://github.com/mastodon/mastodon/blob/v5.0.4/app/lib/activitypub/tag_manager.rb).
An edit that adds or removes a name therefore arrives with other addresses. Fedis used to
drop it together with its new text. `fedis.same_readers` now accepts it on two conditions:

- The audience is the same. A public post stays public, and a direct post stays direct.
- A followers-only or direct post still addresses everybody here whom it reached by
  address. Somebody the author has removed must not see the new text. The post then keeps
  its old text and names for everybody here.

An accepted edit gives nobody access. If Bob adds Carol to a direct post, Alex sees her
name and Carol still gets 404. Other names under the same text replace the old ones
without a new version or live event.

### Changes of a quote policy in M12-05a

Mastodon v5.0.4 sends an Update when an author changes who may quote a post. The Note in it
has no new `updated`, only the activity has a new `published`. Fedis used to fetch the Note to
confirm such an Update. Mastodon serves a [copy that is up to three minutes old](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/concerns/cache_concern.rb),
so the change was lost. A `published` later than the last known change now dates the Update. An
older one still leads to a fetch.

## PostgreSQL 19 experiment

Run `bash docs/experiments/federation.sh` with Docker. The [experiment](experiments/federation.sh)
starts after authentication and audience checks. It uses synthetic revisions
with known ordering. ActivityPub provides no equivalent revision counter.

- In each of three runs, eight concurrent deliveries produced one note and
  two authorized recipient records. A conflicting activity ID added none.
- Across 1,500 concurrent create/delete pairs, deletion arrived first 752
  times. No note remained visible. A second actor could neither edit nor
  delete the author's note or prevent its creation with an early deletion.
- One million followers on 1,000 origins yielded 2,000 shared endpoints and
  1,000 personal endpoints in this fixture. Repeating expansion added no
  sends. A direct message to two followers used two personal inboxes.

The [two-server test](compatibility.md#two-server-scenario) needs a running
Mastodon v5.0.4 peer. Follow a locked account
in both directions, approve it and deliver a followers-only post. Verify
that a second account on the same host cannot fetch it. Interrupt the sender
after acceptance, retry, edit and delete. Check both timelines and direct
fetches. Repeat with key rotation, forwarded activities and a slow peer.
Measure queue age, retained bytes and end-to-end delay for healthy servers.
