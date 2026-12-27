# Mastodon compatibility and tests

## Decision

Start with a client registering an app, a locked account
approving a follower and a private post. Carry that example through the
REST API, streaming and delivery between servers. Check what each viewer
can see before and after permissions change.

The first reference is [Mastodon v5.0.4](README.md#reference-release).
The [roadmap](roadmap.md#milestones) maps the cases to proposed milestones.
A passing reference test describes
Mastodon. A Fedis match requires the same observable result from a running
Fedis build. Existing SQL experiments check individual design assumptions.

## First compatibility matrix

Alice has a locked profile. Bob requests to follow her. Carol is an
unrelated local account. Alice posts without mentioning anyone while
Bob's request is pending.

| Case | Action | Observed on Mastodon v5.0.4 | Fedis |
| --- | --- | --- | --- |
| C01 | Read [instance information](https://docs.joinmastodon.org/methods/instance/) and [OAuth metadata](https://docs.joinmastodon.org/methods/oauth/#authorization-server-metadata) | Both return JSON and `200`. The instance reports API level `12`. OAuth advertises app registration and `S256`. | [Partial](#c01-partial-comparison). Both return 200. Android receives level 3 for S256. |
| C02 | [Register an app](https://docs.joinmastodon.org/methods/apps/#create) and request a `read` token with `client_credentials` | App verification returns `200` and the same app ID without client credentials. Account verification returns `422`. | Intentional enrollment difference. [Verification](#c02-app-verification) matches statuses and credential omissions but lacks three metadata fields. |
| C03 | [Revoke](https://docs.joinmastodon.org/methods/oauth/#revoke) the app token twice | Each revocation returns `200` and `{}`. App verification returns `401` after each attempt. | Matched after enrollment. |
| C04 | Resolve Alice with [WebFinger](https://docs.joinmastodon.org/spec/webfinger/) and fetch the advertised actor without a signature | WebFinger returns `200` in both runs. With `AUTHORIZED_FETCH=actors` the actor request returns `401`. With `none` it returns `200`, the same actor URI and `manuallyApprovesFollowers=true`. | Matched [local HTTP results](#c04-actor-fetch) for discovery and both actor fetch modes. [Both peer directions](#m5-21-live-peer-exchange) matched in actors mode. |
| C05 | [Publish](https://docs.joinmastodon.org/methods/statuses/#create) with `visibility=private` and repeat with the same `Idempotency-Key` | Both responses identify the same status by its decimal string ID. Before approval, Bob, Carol and anonymous readers receive `404` on direct lookup. | [Matched lookup](#c05-and-c06-local-status-lookup). Publish response is partial. |
| C06 | Alice [approves Bob](https://docs.joinmastodon.org/methods/follow_requests/) | Bob can read the existing post. Carol still receives `404`. | [Matched](#c05-and-c06-local-status-lookup). |
| C07 | Alice edits the post. Bob and Carol request [history](https://docs.joinmastodon.org/methods/statuses/#history). | ID and visibility stay unchanged. Bob sees the edited text and both versions oldest first. Carol receives `404` for history. | [Matched](#c07-local-text-edits). See [the fields of an edit](#m12-08-edits-and-sources). |
| C08 | Bob unfollows. Alice deletes the post. | Bob loses access to both post and history immediately on unfollow. After deletion Alice also receives `404` on both reads. | [Matched](#c08-local-deletion). |

### C04 actor fetch

On the Fedis `d24a091` base with M5-09, run
`cargo test --locked --test serve actor_fetch_policy -- --ignored`
with Docker and PostgreSQL 19. The Rust 1.100.1 HTTP/1.1 fixture read
Alice's WebFinger self link from a running Fedis binary with a disposable
actor wrapping key. As in the Mastodon v5.0.4 reference, discovery returned
200 in both modes. Unsigned GET returned 401 with
`FEDIS_AUTHORIZED_FETCH=actors` and 200 with `none`. The latter returned
`application/activity+json`, the advertised URI and
`manuallyApprovesFollowers=true`.

The [isolated peer test](../src/outbound/tests/incoming.rs) used Hyper
1.13.1 and synthetic Cavage and RFC 9421 requests to verify signed GETs,
inbox proof checks and concurrent rotation. See [M5-21](#m5-21-live-peer-exchange) for live inbound
Mastodon requests and replay after durable acceptance.

### C05 and C06 local status lookup

At `f0fc34d`, run `bash docs/experiments/mastodon.sh actors` and
`cargo test --locked --test serve local_post_compatibility -- --ignored --nocapture`
with Docker and port 8080 free. [Mastodon v5.0.4](experiments/mastodon.sh)
used Ruby 4.0.10 Net::HTTP 0.9.1. [Fedis 0.1.0](../tests/serve.rs)
used the HTTP/1.1 socket client built with Rust 1.100.1. Both runs used
local HTTP, separate PostgreSQL 19 databases and independent synthetic
accounts with user tokens. No remote delivery was tested.

Fedis repeated C05–C08 after a graceful server restart with the original
database and grants. Alice still received 404 for the deleted post and
history. A fresh key produced a different post ID. Both passes gave the
following results against the same reference run. All 404 responses had
a JSON error string and contained neither version.

**C05 matched for retry and access.** Bob's follow returned 200 with
`requested=true` and `following=false`. Alice published followers-only
text and retried with the same key. Both responses returned 200 and
the same decimal string ID within each system. Pending Bob, unrelated
Carol and an anonymous reader each got 404 on lookup.

**C06 matched for access.** Approval returned 200 with `followed_by=true`
and `requested_by=false`. Bob's GET returned 200 with the original ID,
`private` visibility and `<p>first version</p>`. Carol still received 404.

**Intentional security difference.** On the second Fedis pass Alice
included `?request_id=2` on approval. Fedis requires the generation for
a replacement request to prevent stale decisions. Clients that always
send the simple first-approval URL can receive 404 on later requests.

### C07 local text edits

**C07 matched for identity, order and access.** In the [paired runs](#c05-and-c06-local-status-lookup),
Alice's PUT and Bob's GET returned 200 with `<p>second version</p>`.
ID, URI, URL, creation time and private visibility stayed stable within
each system. The edit time changed from null to a string. Bob's history
returned 200 with two items, first version then second. Carol got 404.

### C08 local deletion

**C08 matched for access and ID.** The response matches since
[M12-08](#m12-08-edits-and-sources). In the [paired runs](#c05-and-c06-local-status-lookup),
unfollow returned 200 with both following and requested false. Bob got
404 for the post and history immediately. Alice's DELETE returned 200
with the same ID. Both reads then returned 404 for Alice.

### Partial response support in C05–C08

The clients above print field names for comparison. These differences
limit client compatibility even though the access checks matched.

- **C05 and C06.** With migration 0107 and a token that can read statuses,
  publish and retry return the [same status as lookup](posts.md#reading-local-statuses).
  The original write-only fixture still receives only `id`. The public
  account summary omits profile text and images. Mentions and custom
  emojis are empty, and the status lacks `application` and `replies_count`.
- **C08.** Until [M12-08](#m12-08-edits-and-sources) Fedis returned only `id` on
  deletion. A token that can read now gets the status with `text`, as in Mastodon.
- **C07.** An edit returned part of the status until M12-08 and now returns
  the same as lookup. History items shared
  `account`, `content`, `created_at`, `sensitive` and `spoiler_text`.
  Fedis also included `language`. Only Mastodon included `emojis` and
  `media_attachments`.

Run `cargo test --locked --test serve android_status_response -- --ignored`
with Docker and port 8080 free. The test publishes public text, retries
with changed input, checks the response against GET and verifies that a
silent direct recipient stays hidden. In a separate JVM check with Gson
and Android stubs, Mastodon for Android's
[Status](https://github.com/mastodon/mastodon-android/blob/4f503d66bb5a67cd34895325ca41b5e5c6eb03dd/mastodon/src/main/java/org/joinmastodon/android/model/Status.java)
rejected the ID-only response. The updated loopback response passed
`Status.postprocess()`, including the nested account check. This check
covered a plain text post without attachments on the JVM.

### C01 partial comparison

Run `cargo test --locked --test serve -- --include-ignored` at `6ac24eb`
with Docker and port 8080 free. The [HTTP/1.1 socket client](../tests/serve.rs)
queries Fedis 0.1.0 on loopback with PostgreSQL 19 and separate roles.
As in the [Mastodon v5.0.4 assertions](experiments/mastodon.sh), both
requests return JSON with status 200. The instance supplies the configured
domain, title, version, configuration object and registration flag.
OAuth advertises S256 and app registration at the configured origin.
Fedis uses `one.test` as domain and title. The client follows all five
discovered endpoints locally, including authorization with S256.

Fedis now returns `description` as an empty string, matching Mastodon's
[default short description](https://github.com/mastodon/mastodon/blob/v5.0.4/config/settings.yml#L6).
In a JVM test with Gson and Android stubs, [Mastodon for Android at
`4f503d6`](https://github.com/mastodon/mastodon-android/blob/4f503d66bb5a67cd34895325ca41b5e5c6eb03dd/mastodon/src/main/java/org/joinmastodon/android/model/Instance.java#L24-L28)
rejected the missing field and accepted the updated loopback response.

For the [Android user agent](https://github.com/mastodon/mastodon-android/blob/4f503d66bb5a67cd34895325ca41b5e5c6eb03dd/mastodon/src/main/java/org/joinmastodon/android/api/MastodonAPIController.java#L102)
`MastodonAndroid/<version>`, discovery returns `api_versions.mastodon = 3`
to enable [S256](authentication.md#client-compatibility). The app also uses
v2 grouped notifications and unread counts at this level. Other clients
still receive `api_versions: {}` because level 3 also covers
[attribution domains](https://github.com/mastodon/mastodon/commit/a3baae0b99),
which Fedis has not implemented. Responses vary by User-Agent and disable
caching. No authorization decision depends on that header.

Run `uv run --with playwright tests/admin.py IMAGE` with the local image,
Chromium and Docker. The test replays the Android requests through app
registration, a virtual passkey in Chromium, explicit profile consent,
the exact app redirect, JSON exchange, account lookup and revocation.
It checks missing and wrong PKCE proofs, plain challenges and changed
callbacks. In a separate JVM check, the pinned Android models accepted
the discovery, app, token and account responses and selected PKCE.
The browser test captures the redirect before launching an external
application. Physical device handoff remains untested.

Remaining differences against the v5.0.4 serializers keep C01 partial.

- [Instance](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/rest/instance_serializer.rb)
  lacks `source_url`, `usage`, `thumbnail`, `icon`, `languages`,
  `wrapstodon`, `contact` and `rules` in Fedis. Registration defaults to closed.
  [Public signup](administration.md#public-signup) enables OAuth registration
  and adds `approval_required`, `reason_required` and `url`. Fedis omits
  `message` and `min_age`. [`configuration.urls.streaming`](streaming.md#server-sent-events-in-m6-12)
  is present. Configured upload storage also enables
  [`configuration.media_attachments`](media.md#audio-processing).
  [Composer limits](#m10-03-composer-limits) include statuses and polls.
  `vapid` appears once [push](notifications.md#web-push) is configured.
  Fedis omits `statuses.characters_reserved_per_url` because short URLs
  keep their actual length. Poll expiry ranges from one second to 30 days
  versus Mastodon's five minutes to one month. Fedis also omits other
  URLs, `accounts`, `translation`, `timelines_access`,
  `limited_federation` and `collections`.
- [OAuth](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/oauth_metadata_serializer.rb)
  lacks `service_documentation` in Fedis. The [advertised subset](authentication.md#authorization-server-discovery)
  includes `create` only for open signup and excludes unimplemented scopes.
  Client credentials require operator enrollment.

### Elk browser client baseline

[M10](tasks/m10.md) starts from Fedis 0.3.5 (`cba5a45`). The probes below
used a fresh PostgreSQL 19 database, synthetic credentials and direct HTTP
with the configured Host. They did not run a complete Elk login or test
a deployment's reverse proxy.

- [Elk v1.0.1](https://github.com/elk-zone/elk/blob/v1.0.1/server/utils/shared.ts#L49-L76)
  registers on its server and [requests a code](https://github.com/elk-zone/elk/blob/v1.0.1/server/api/%5Bserver%5D/login.ts#L22-L31)
  without S256. Registration returned 200. Authorization returned 400
  `invalid_request` for the public registration and 303 to consent with
  S256 or after explicit enrollment of that ID. The [release token JSON](https://github.com/elk-zone/elk/blob/v1.0.1/server/api/%5Bserver%5D/oauth/%5Borigin%5D.ts#L33-L46)
  includes `scope`. [Revision 8b6ffc7](https://github.com/elk-zone/elk/blob/8b6ffc779891afa4282fd50545e90719a5e575b7/server/api/%5Bserver%5D/oauth/%5Borigin%5D.ts#L33-L45)
  omits it. Neither supplies `code_verifier`. Both shapes failed parsing
  with `invalid_request`. With a dummy code and verifier, only the shape
  without `scope` reached `invalid_grant`.
- Browser-style `OPTIONS` with `Authorization` requested for account
  verification and home returned 405 without CORS headers. Elk's
  [browser client](https://github.com/elk-zone/elk/blob/v1.0.1/app/composables/masto/masto.ts#L23-L44)
  contacts Fedis directly. The [masto.js paginator](https://github.com/neet/masto.js/blob/v7.10.0/src/adapters/action/paginator-http.ts#L18-L38)
  needs a readable `Link` to continue.
- Applying Elk's [character counter](https://github.com/elk-zone/elk/blob/v1.0.1/app/composables/users.ts#L73)
  and [poll validation](https://github.com/elk-zone/elk/blob/v1.0.1/app/composables/masto/publish.ts#L50-L55)
  to the v2 response raised JavaScript errors for missing `statuses` and
  `polls` under `configuration`. Changing only the version string left
  both errors unchanged. Keep the Fedis version and [tested API levels](#c01-partial-comparison).
- Under `/api/v1/`, GET returned 405 for `lists` and `lists/1/accounts`
  and 404 for `preferences`, `custom_emojis`, `followed_tags`,
  `follow_requests`, `announcements` and `instance`. `GET /api/v2/filters`
  returned 404. Elk [catches a preferences failure](https://github.com/elk-zone/elk/blob/v1.0.1/app/composables/users.ts#L153-L178)
  and reads [visibility](https://github.com/elk-zone/elk/blob/v1.0.1/app/composables/masto/statusDrafts.ts#L16-L23)
  and [language](https://github.com/elk-zone/elk/blob/v1.0.1/app/composables/masto/publish.ts#L20)
  from the verified account's `source`. Fedis omits both fields in
  [migration 0105](../migrations/0105_credential_account.sql). There is no
  evidence Elk needs the announcements, filters or follow request indexes
  at login.

### M10-01 browser access

Fedis 0.3.5 (`b876a7d`) passed a Chromium 159 probe from
`https://elk.test` to `https://one.test` with disposable TLS, PostgreSQL 19,
synthetic grants and `FEDIS_ELK_ORIGIN=https://elk.test`. The harness
bundled Elk v1.0.1's `mastoLogin` with masto.js 7.10.0 and stubbed the
Nuxt state. It read v2 discovery, verified the account and followed the
home paginator to a distinct older post with `limit=1`. Browser fetch
replayed a keyed JSON status with the same returned ID and read the 401
JSON after revocation. A third origin could not read discovery. Full Elk
sign-in and composer behavior remain open.

### M10-02 JSON code exchange

On Fedis 0.3.5 with PostgreSQL 19, `tests/serve.rs` exercised both
[Elk payloads](#elk-browser-client-baseline) after separate approvals.
Only the enrolled registration could omit S256. Both exchanges returned
`read write follow push`, even when a further request tried to substitute
other scopes. Verified replay invalidated the bearer.

A disposable HTTPS probe used Chromium on `one.test` for passkey login
and consent. The harness intercepted the callback, supplied the enrolled
registration to Elk v1.0.1's server handler and posted its JSON to Fedis.
On `elk.test`, Elk's `mastoLogin` with masto.js 7.10.0 verified the
account. The probe stubbed Nuxt state and storage. Full navigation through
Elk remains for M10-05. The Android request replay in `tests/admin.py`
also passed, including JSON revocation.

### M10-03 composer limits

Run `cargo test --locked --test serve composer_limits -- --ignored` with
Docker and port 8080 free. On PostgreSQL 19, both User-Agent variants
returned the same limits with each storage configuration. The test
compares [text and URL boundaries](posts.md#edits-media-and-polls),
polls and [attachment limits](media.md#audio-processing) with HTTP results.

In Chromium at `https://elk.test`, a probe replayed both instance responses
at `https://one.test` through masto.js 7.10.0's `v2.instance.fetch()`.
It ran the Elk v1.0.1 counter and publish checks with plain text and
stubbed editor and Vue state. The counter accepted 500 fox emoji and
476 letters followed by a space and a long HTTPS URL. It flagged 501
letters. Four choices with a 100-character first option passed and
101 characters disabled publishing.

Elk uses `string-length` for text, discounts remote mentions and adds the
warning to the same budget. Its option check uses UTF-16 code units.
These can differ from Fedis for combined characters, mentions, warnings
and emoji. Its upload picker falls back to four for a zero limit and
expects media metadata. This probe did not exercise the picker or publish
from Elk.

### M10-04 draft defaults

With Docker, PostgreSQL 19 and port 8080 free, run
`cargo test --locked --test serve -- --ignored posting_defaults app_tokens authorization_tabs`.
The two endpoints agreed on [defaults](authentication.md#authorized-identity)
for both owners and for the locked profile’s editor. The editor's
private write returned 403. Only the owner's followers-only post was stored.

A Chromium probe from `https://elk.test:8443` fetched both responses from
`https://one.test:8443` through masto.js 7.10.0 with synthetic grants and
a loopback TLS proxy. Elk v1.0.1's `getDefaultDraftItem` with stubbed
`currentUser` produced private drafts for the locked profile's owner and
editor and a public draft for the unlocked profile. Each draft started
with an empty language and sensitivity off. Explicit direct replies
stayed direct. The probe did not sign in or submit through Elk.

### M10-05 Elk login and home

The [browser drill](administration.md#elk-browser-drill) ran unmodified
Elk v1.0.1 (`ace6a4c`, masto.js 7.10.0, Node 24) at `https://elk.test`
against Fedis 0.3.5 (`7b7d344`, PostgreSQL 19) at `https://one.test`.
Playwright 1.66.1 drove Chromium 159.0.8154.112 with a virtual passkey.

Elk registered once (200). Its request without S256 returned 400
`invalid_request` until the operator enrolled that cached ID. Denying
consent returned `access_denied` and left no code or user token. Elk's
callback displayed a 422 for the missing code. A fresh login with the
same ID and approval for `@alex` reached the real Elk callback, redirected
to sign-in completion and verified Alex's account ID.

Elk sometimes fetched the initial page twice during startup. The browser
could read the first page's `Link` and Elk requested its next URL. The two
consecutive pages contained 30 and 15 posts. All 45 seeded IDs and the
rendered cards appeared in descending order without gaps or duplicates.
Push subscription and followed tags returned 404 without blocking home.
Publishing and streaming remain unverified in this drill.

### M10-06 Elk text drafts

The [same isolated browser drill](administration.md#elk-browser-drill)
with Elk v1.0.1, masto.js 7.10.0 and PostgreSQL 19 captured this JSON
from the home editor after choosing Followers only. Elk sent no
`Idempotency-Key` on `POST /api/v1/statuses`.

```json
{"status":"FixtureDraft","quote_approval_policy":"public","visibility":"private","sensitive":false,"spoiler_text":"","language":"en","media_ids":[]}
```

Fedis 0.3.5 (`6f4c2fa`) returned 422 for the unknown policy field.
With M10-06 the response was 200 with private visibility. The same ID
appeared in home after reload and Elk rendered the text. A follower
read the post (200) but could not quote it (422). An unrelated reader
could read a public control (200) and received 404 for the draft.

Direct browser requests also confirmed that `nobody` prevented quoting a
public post. Conflicting fields and the unsupported `followers` policy
returned 422. Replaying a separate keyed private submission returned
the same ID and stored one post. See [policy mapping](posts.md#local-quotes-in-m7-04).

### M10-07 Custom emoji catalog

On Fedis 0.3.5 (`db9fdc0`), anonymous `GET /api/v1/custom_emojis`
returned 404. At `a0ce6d7` both anonymous and bearer requests returned
200 with JSON `[]`. Fedis has no listed local emoji.

In the [isolated browser drill](administration.md#elk-browser-drill)
with PostgreSQL 19, Elk v1.0.1 (masto.js 7.10.0) fetched the empty
catalog on the first opening of the picker. Selecting 😀 inserted
the standard emoji into the home editor.

### M10-08 List reads

In the [isolated browser drill](administration.md#elk-browser-drill),
Elk v1.0.1 with masto.js 7.10.0 displayed the title returned by
`GET /api/v1/lists`. Direct browser requests from Elk's origin verified
an empty index, added one followed account and read both its public card
and the list containing it. The [members request](https://github.com/elk-zone/elk/blob/v1.0.1/app/pages/%5B%5Bserver%5D%5D/list/%5Blist%5D/index/accounts.vue#L21)
asks for 1,000 entries. Fedis [caps the page](timelines.md#reading-lists-in-m10-08)
at 40. The HTTP test followed member cursors. The drill did not verify
Elk's member editor or its handling of larger lists.

### M10-09 Followed hashtags

In the [isolated browser drill](administration.md#elk-browser-drill),
direct API requests from Elk's origin followed both decomposed and
composed forms of `café`. Elk v1.0.1 with masto.js 7.10.0 displayed a
single card on its Hashtags page. A direct unfollow left an empty array.
The HTTP test followed [page links](timelines.md#followed-hashtags-in-m10-09)
across an unfollow. The browser check covered one page.

With the same Elk build, the previous drill from `92e1c4e` passed on
that commit but timed out waiting for the Home editor with the new
endpoint. After signing in, paging through Home and reloading directly,
the fixture found no publish widget. Visiting Hashtags via Elk's navigation
and returning home allowed publication on two clean builds. Direct Home
editor availability remains open for M10-13.

### M10-10 Incoming follow requests

In the [isolated Elk v1.0.1 drill](administration.md#elk-browser-drill),
direct browser calls from Elk's origin returned Dave's account to Alex
after Dave requested to follow Alex's locked profile. Dave's own collection
was empty. Withdrawing the request emptied Alex's collection. This checks
the API directly and leaves Elk's decision UI unverified.

The HTTP tests also paged across a withdrawal with notification jobs
deferred and listed an imported requester from a simulated inbox.
[Replacement requests](accounts.md#individual-permissions) required
the current generation for a decision.

### M10-11 Announcements and content filters

On fresh databases, the [Mastodon v5.0.4 probe](experiments/mastodon.sh)
and Fedis 0.3.5 with M10-11 applied to `18aed29` both returned HTTP 200
and `[]` for authenticated reads of `/api/v1/announcements` and
`/api/v2/filters`. The [Elk v1.0.1 drill](administration.md#elk-browser-drill)
with masto.js 7.10.0 made direct browser requests from Elk's HTTPS origin.
This comparison covers [empty collections](authentication.md#read-only-announcements-and-content-filters)
only. It does not establish that Elk requests either index during login.

### M10-12 Legacy instance discovery

For C01, Fedis 0.3.5 with M10-12 applied to `8a6b048` served both public
instance routes to [Elk v1.0.1](administration.md#elk-browser-drill)
with masto.js 7.10.0 and PostgreSQL 19. Direct browser reads agreed on
the configured domain, version, limits and open and closed signup states.
After normal v2 discovery, a simulated v2 404 triggered [Elk's fallback](https://github.com/elk-zone/elk/blob/v1.0.1/app/composables/masto/masto.ts#L41-L78).
Elk converted `uri` to `domain` and `urls.streaming_api` to
`configuration.urls.streaming`. Its cache retained the same limits and
the v1 boolean `registrations`. Elk supplies its own API version hint
during conversion. Fedis advertises no API level on v1.

Compared with the [Mastodon v5.0.4 serializer](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/rest/v1/instance_serializer.rb),
Fedis omits statistics, thumbnail, invite policy, featured tag
limits and `characters_reserved_per_url`. [M14-02](#m14-02-instance-settings-and-rules)
has added descriptions, contact, languages and rules. Both versions omit media limits
without storage and report zero attachment capacity in that case.

### M10-13 Complete Elk workflow

Two fresh [browser drills](administration.md#elk-browser-drill) passed
with Fedis 0.3.5 (`206ec7a` plus M10-13, image `sha256:a6ee27955fe2f12091e0d2ece1fe69026ee5aebebf2a415e5ab77dbff4fe8508`),
PostgreSQL 19.0 and local media storage. Elk v1.0.1 (`ace6a4c`,
locked masto.js 7.10.0) built with Node 24.24.0 and pnpm 11.6.0 and ran
on Node 24.23.0. Playwright 1.66.1 drove Chromium 159.0.8154.112.

**In Elk.** After operator enrollment and passkey approval, Alex saw
45 posts across pages of 30 and 15, the followed café tag and a list
title. A followers-only post and two poll choices survived reload.
Pasting a 32 × 32 PNG returned 200 and exposed the attachment removal
control. Selecting 😀 inserted it into the editor. On home, Elk's user
stream delivered Carol's private update and a favourite notification.
Opening new items showed the matching post and the notification badge
changed. The signed-in composer raised no uncaught error. Chromium
reported no CORS failures after allowing Elk to read the optional
`/nodeinfo/2.0` probe's 404.

**Separate probes.** The fixture set up follows and list membership,
checked keyed replay and reader permissions, read the uploaded media
metadata and matched the live notification ID to the REST inbox.
An unrelated reader received 404 for the private posts. Server-side
`POST /oauth/revoke` returned 200, Elk's socket closed and its bearer
returned 401 on account verification. A separate fixture grant for
Alex still verified and received Carol's next private post over a
browser WebSocket.

**Gaps.** The upload check covers paste and the attachment control.
Native file selection, draft image rendering and publishing media remain
unverified. The isolated browser reported pre-login fetch failures.
The signed-in check excludes two observed exceptions outside the editor,
an unavailable language model and Elk reading `lastReadId` on a missing
notification marker. The second grant bypassed interactive login.

### Android profile editing baseline

[Mastodon for Android v2.13.8](https://github.com/mastodon/mastodon-android/blob/v2.13.8/mastodon/src/main/java/org/joinmastodon/android/api/requests/accounts/UpdateAccountCredentials.java#L27-L87)
sends multipart `PATCH /api/v1/accounts/update_credentials` even for
a single display name or bio. [Preference changes](https://github.com/mastodon/mastodon-android/blob/v2.13.8/mastodon/src/main/java/org/joinmastodon/android/api/requests/accounts/UpdateAccountCredentialsPreferences.java#L9-L35)
use JSON on the same route.

On a disposable Fedis 0.3.5 (`cba5a45`) with PostgreSQL 19, replaying
`display_name=Test` and `note=Bio` as separate multipart requests and
a JSON preferences request with a dummy bearer returned 405, `Allow:
GET,HEAD` and zero body bytes. The [account lookup route](../src/lib.rs)
matched the path without a PATCH handler. The app's
[error parser](https://github.com/mastodon/mastodon-android/blob/v2.13.8/mastodon/src/main/java/org/joinmastodon/android/api/MastodonAPIController.java#L217-L245)
expects an object with an `error` string. A reduced Gson 2.8.9 check
reproduced “Error parsing an API error” for an empty response and read
the message from `{"error":"Invalid field"}`.

[M10-14](tasks/m10.md#m10-14) reproduced the empty 405 on `cba2544`.
With migration 0113, `cargo test --locked --test serve android_profile_text -- --ignored`
replayed the v2.13.8 multipart text requests on PostgreSQL 19. Authenticated
edits returned 200, survived a server restart and matched public and private
reads. Invalid forms and denied edits returned JSON errors without changing
the profile.

[M10-15](tasks/m10.md#m10-15) reproduced a 400 for indexed multipart
fields before migration 0114. On PostgreSQL 19,
`cargo test --locked --test serve android_profile_fields -- --ignored`
replayed additions, reordering, edits and the empty pair for clearing.
Credential reads preserved source text. Public profile reads returned
escaped fields in index order. Invalid pairs and verification claims
returned JSON errors and left the account unchanged.

[M10-16](tasks/m10.md#m10-16) replayed multipart and JSON settings with
`cargo test --locked --test serve android_profile_settings -- --ignored`
on PostgreSQL 19. After restart the private draft, de-AT language and
`nobody` quote policy matched the save. A JVM probe with Gson 2.8.9 and
v2.13.8 Account, Source and Preferences models parsed the PATCH and
reloaded credentials and preferences. UpdateAccountCredentialsPreferences
serialized the same settings again. The probe stubbed Android dependencies
and transport.

[M10-17](tasks/m10.md#m10-17) replayed multipart avatar and header
uploads with `cargo test --locked --test serve android_profile_images -- --ignored`
on PostgreSQL 19 and a private filesystem store. After replacement and
restart, credentials, public profile, lookup and public timeline agreed
on the URLs.
The fetched PNGs matched the input pixels without EXIF and the old URLs
returned 404. The test used synthetic images.

### M10-18 Android profile round trip

Mastodon for Android v2.13.8 passed the profile check against Fedis
0.3.5 (`cbab623`, migration 0116, PostgreSQL 19.0, x86-64 Linux, private
filesystem media store). Build the unmodified [tag at 12a3700](https://github.com/mastodon/mastodon-android/tree/12a37003232e2d655c9c0091f260ce97d94948aa)
with JDK 17 and `./gradlew :mastodon:assembleGithubDebug` (version code 199).

1. Install on a fresh Android 10 Google APIs x86 emulator. Trust a disposable
   system CA, map `one.test` to loopback and reverse TCP 443 to a local TLS
   proxy with a certificate for that name. Block external traffic and
   disable device and proxy access logs. For diagnostics retain only
   methods, route names, statuses, content types and profile part names.
2. Provision active synthetic owners Alice and Bob as in
   [local_accounts](../tests/serve.rs). Log in to `one.test`. For this
   isolated run the proxy supplied a fresh Alice browser session at
   authorization via `fedis.start_session` and `fedis.use_session`, skipping
   passkey entry. Approve Alice in Chrome. App registration, token exchange
   and credential verification returned 200. An unrelated startup request
   to `GET /api/v1/filters` returned 404.
3. In Profile → Edit profile save `aliceRiver`, bio `Blue sky`, then City
   (Berlin) and Hobby (Sailing) in order. Replace the avatar with a blue
   disk on yellow and the header with a purple to cyan gradient from
   Downloads. All six multipart PATCHes to
   `/api/v1/accounts/update_credentials` returned 200. Parts were
   `display_name`, `note`, indexed `fields_attributes[i][name]` and
   `[value]` pairs (resending both on the second save), `avatar` and `header`.
4. In Settings → Alice → Privacy and reach enable discovery and search.
   Return to the account menu, open Posting defaults, choose Followers
   and Afrikaans, then go back. One JSON PATCH to the same route returned 200.
5. Force-stop, clear the app cache while keeping account data, relaunch
   and refresh Profile. Both images loaded (200) and the text and fields
   matched. Reopen account settings to refresh `GET /api/v1/accounts/verify_credentials`
   and `GET /api/v1/preferences` (both 200). Both switches stayed on and
   both posting choices persisted. Independent reads confirmed
   `discoverable`, `source.indexable`, visibility `private` and language `af`.
   With Bob's read grant, `GET /api/v1/accounts/{alice_id}` returned 200
   with matching identity, name, bio, ordered fields and image URLs,
   without `source`. Both URLs served distinct PNGs.
6. Add a third field with a single space as label and a nonempty value.
   Save returned 400 and the app showed “Invalid profile settings”.
   Restrict the app token to `read` in the disposable database, correct
   the label to Sport and retry. The app displayed `insufficient_scope`
   (403), a technical message. After each rejection fresh credential,
   preference and Bob profile JSON matched the saved state exactly, as
   did both image digests.

### M13-01 One profile in the web client and the app

On 2026-12-26 the web client and Mastodon for Android v2.13.8 changed the same profile on one Fedis with PostgreSQL 19,
set up as for M10-18. The client ran in Chromium 161 and the app on an Android 10 emulator.

| Step | Result |
| --- | --- |
| Name, a bio with two lines, two fields, both images and approval of followers saved in the client | The app shows all of them. Its editor has the line break, its profile shows a space instead. |
| "Quiet public" and German saved in the client | A new post in the app begins as "Quiet public", and its posting defaults show both. |
| Name, bio and visibility "Followers" saved in the app | The client shows them after a reload. Fields, language, quote policy and rules stay. |
| Discovery on in the client | The app keeps it when it saves other settings. |
| Texts, fields and images cleared in the client | After a refresh the app shows the handle, no bio and no fields. |
| Language set back to that of the browser | The app shows no posting language. |

The app reads the posting defaults only when its composer or its main settings [open](https://github.com/mastodon/mastodon-android/blob/v2.13.8/mastodon/src/main/java/org/joinmastodon/android/fragments/settings/SettingsMainFragment.java#L88-L90).
"Account settings" on the profile shows the ones from before until then.
The app offers no quote policy, because Fedis announces API version 3 to it. The order of home exists only in Fedis.

### C02 app verification

Run both commands at `b17a3dd` with Docker and loopback port 8080 free.
Each client sends HTTP requests to its own server on loopback with a
fresh PostgreSQL 19 database.

```sh
bash docs/experiments/mastodon.sh actors
cargo test --locked --test serve app_tokens -- --ignored
```

The [reference script](experiments/mastodon.sh) uses Ruby 4.0.10
Net::HTTP 0.9.1 against the digest-pinned Mastodon v5.0.4 image at
`reference.test` with `AUTHORIZED_FETCH=actors`, Puma and Redis 7.
The [Rust socket client](../tests/serve.rs) uses HTTP/1.1 against Fedis
0.1.0 at `one.test` with separate migration and runtime roles.

**Ordinary registration.** Both clients post form data to `/api/v1/apps`
with name `Example`, scopes `read write` and callback
`https://client.test/callback`. Both get `200` with a string ID, name,
null website, scopes array, `redirect_uri`, `redirect_uris`, `client_id`,
`client_secret` and `client_secret_expires_at` set to zero.
Post those credentials with `grant_type=client_credentials&scope=read`
to `/oauth/token`. Mastodon issues a token immediately. Fedis returns
`401` with `invalid_client`, an [intentional difference](authentication.md#confidential-client-enrollment).

**Fedis enrollment.** The fixture operator calls
`SELECT fedis.enroll_client($1)` with the registered client ID.
The client repeats the same grant. Mastodon needs no operator step.

**Verification.** Both successful grants return `200` with `access_token`,
`token_type` of `Bearer`, scope `read` and integer `created_at`. Send that
bearer to `GET /api/v1/apps/verify_credentials`. Both return `200` with
the original string ID, name and explicit null website. Both omit the
client ID, secret and secret expiry. **Partial match.** Mastodon also
returns the registered `scopes`, `redirect_uri` and `redirect_uris`.
Fedis omits all three. Both return `422` for
`GET /api/v1/accounts/verify_credentials`. This checks app tokens only.
User grants and browser consent remain pending.

### C03 app revocation

The same runs submit the owner's form credentials and token twice to
`POST /oauth/revoke`. Both servers return `200` and `{}` each time.
Repeating app verification after each call returns `401` on both.
Fedis also rejects the token after restart while a sibling token still
works. A different enrolled client's revocation leaves the token valid.

### Reproduce the reference results

Run the [reference test](experiments/mastodon.sh) from the repository root
with Docker. Both commands passed against the pinned image.

```sh
bash docs/experiments/mastodon.sh actors
bash docs/experiments/mastodon.sh none
```

Each run starts Mastodon, PostgreSQL 19 and Redis 7 on an isolated loopback
interface. Redis belongs to the reference environment. Both runs also checked
`GET /health` and the types of `title`, `configuration` and
`registrations.enabled` on the instance response. The script creates
three synthetic users and their user tokens inside Mastodon. It exercises
HTTP through Puma, including real app registration and token revocation.
It skips browser consent, TLS, background delivery and peer communication.

The new account advertised `/ap/users/<id>`. Follow the verified `self` link.
Mastodon [also supports username-based actor URIs](https://github.com/mastodon/mastodon/blob/v5.0.4/app/lib/activitypub/tag_manager.rb#L37-L60).
Keep actor IDs stable and independent of the public profile URL.

### C09 browser authorization

Browser probe 1 (a local Python client using Playwright 1.66.1 and headless
Chromium 159.0.8154.112) drove both servers. The S256 flow worked on both.
The same client without PKCE could sign in only on Mastodon. This observation
does not establish compatibility with the [native apps](authentication.md#client-compatibility).

- **Fedis `71fffe0`** used the disposable PostgreSQL 19 setup from
  `tests/serve.rs::authorization_tabs`. A temporary fixture hook supplied
  the rotated session cookie for Jo after simulated passkey authentication.
  Jo selected the editor membership for `@sam` on approval. Denial and
  omitted PKCE ran in one fresh database and the other cases in another.
- **Mastodon v5.0.4** used the pinned image and isolated PostgreSQL 19,
  Redis 7 and Puma configuration from [mastodon.sh](experiments/mastodon.sh)
  with `AUTHORIZED_FETCH=actors`. In place of the API scenarios, create
  a confirmed, approved synthetic Sam with a random password. The first
  request redirected to `/auth/sign_in`. Sam signed in there and returned
  to consent. Later requests reused that browser session.
- A temporary loopback HTTPS proxy routed document requests for `one.test`
  or `reference.test` to the corresponding HTTP listener, marking the
  scheme as HTTPS for Puma. It answered `client.test` callbacks locally.
  The probe used direct HTTP with the same host routing for API calls.
  This tested native HTML form submission with cookies and CSRF fields.
  Subresources were blocked and the browser ignored test certificate errors.
  Neither Fedis login nor production TLS was under test.

#### Sanitized reproduction

Use a fresh registration per case, no confidential enrollment and a new
random state. Send form-encoded POST bodies. The client presents its issued
secret at exchange and revocation as required by the API. Fedis still
[treats it as public](authentication.md#pkce-requirement).

```text
POST /api/v1/apps
  client_name=Browser probe 1, redirect_uris=https://client.test/callback, scopes=read:accounts
GET /oauth/authorize
  response_type=code, client_id=<id>, redirect_uri=https://client.test/callback,
  scope=read:accounts, state=<state>, code_challenge_method=S256,
  code_challenge=<base64url without padding of SHA256(verifier)>
POST /oauth/token
  grant_type=authorization_code, client_id=<id>, client_secret=<secret>,
  redirect_uri=https://client.test/callback, code=<code>, code_verifier=<verifier>
GET /api/v1/accounts/verify_credentials
  Authorization: Bearer <token>
POST /oauth/revoke
  client_id=<id>, client_secret=<secret>, token=<token>
GET /api/v1/accounts/verify_credentials
  Authorization: Bearer <same token>
```

Generate each verifier from 32 random bytes encoded as unpadded base64url.
Registration returned 200. With S256, Fedis redirected (303) to
`/oauth/consent/<interaction>` and Mastodon showed consent at
`/oauth/authorize`. Both rendered 200. Submit the displayed form there.
Fedis returned 303 and Mastodon 302 to the callback, preserving state.

| Case | Mastodon | Fedis |
| --- | --- | --- |
| Approve with S256 | Code, exchange 200 with `read:accounts`, lookup 200 for Sam with string ID, revoke 200, repeat lookup 401 | Matched sequence and identity. Account representation is partial. |
| Deny with S256 | `access_denied` with description and state. No code or token in the callback or database for that app. | Same denial without description. No code or token in the callback. Both grant tables remained empty after this and the omitted-PKCE request. |
| Replace verifier with 43 lowercase x characters | 400 `invalid_grant`, no token | Matched |
| Repeat a successful exchange verbatim before revocation, then retry lookup with original token | 400 `invalid_grant`, lookup still 200 | 400 `invalid_grant`, lookup 401. Fedis revokes the grant on verified replay. |
| Omit both challenge parameters and the verifier | Approval, exchange, lookup and revocation worked as with S256 | Intentional rejection at authorization, 400 `invalid_request` without consent or callback |

In that run Fedis returned only
`id`, `username`, `acct`, `uri` and `url`. Mastodon also included fields
such as `display_name`, `avatar`, `source` and `roles`. The current
[credential account](authentication.md#authorized-identity) adds the first
three and still omits roles. The 401 after
revocation also differed in wording (`invalid_token` on Fedis and
`The access token was revoked` on Mastodon).

## M8-06 status search

With the v5.0.4 image pinned in [mastodon.sh](experiments/mastodon.sh),
run Elasticsearch 8.13.4 in the same isolated loopback namespace, set
`ES_ENABLED=true` and `ES_HOST=127.0.0.1`, then enable indexing for Bob.
Post A (`Häuser 東京駅 🌍 foo-bar`) followed by B (`Häuser 東京 🌍 foo-bar`)
publicly. Reset the Chewy statuses, public statuses, accounts and tags
indexes and refresh before Alice requests `GET /api/v2/search` with
`type=statuses`. A disabled or unreachable Elasticsearch can yield empty
results, so verify the positive control first.

On Fedis base `b76349f` with M8-06 and PostgreSQL 19, run
`cargo test --locked --test serve combined_search -- --ignored`.
The same posts also include `#Bob` to exercise hashtag search. Compare
the status IDs in the combined response in returned order.

| Query | Mastodon | Fedis |
| --- | --- | --- |
| Häuser | B, A | B, A |
| Hauser | B, A | none |
| Haus | none | none |
| 東京 | B, A | B |
| 🌍 | B, A | B, A |
| foo-bar | B, A | B, A |

The shared matches agree on descending ID order. PostgreSQL's simple
dictionary retains the accent and treats 東京駅 as one token. The reference
content analyzer folds accents and matches 東京 within 東京駅. These results
cover the fixture only. Neither server matched the singular Haus.

## Next scenarios

| Order | Scenario | What to check on both servers |
| --- | --- | --- |
| 1 | [User authorization](authentication.md#mastodon-5-client-contract) | [C09](#c09-browser-authorization) exercised the browser flow. Check released mobile clients next. |
| 2 | [Federation](federation.md#receiving-an-activity) | Run the two-server scenario below in both directions. |
| 3 | [Timelines](timelines.md#other-timelines-and-mastodon-compatibility) and [streaming](streaming.md#mastodon-5-client-contract) | Check page boundaries, filters and reconnects. Compare WebSocket and SSE events for creates and edits. [Deletions](streaming.md#deletions-in-m11-14a) are compared. Repeat after access changes. |
| 4 | [Posts](posts.md#replies-quotes-and-boosts) and [media](media.md#mastodon-client-contract) | Check replies, boosts, quotes, polls, ordered attachments, edits and the visibility of embedded content. |
| 5 | [Search](search.md#mastodon-client-contract) and [notifications](notifications.md#reading-and-grouping) | Compare result visibility, grouping, filters, read markers and counts before and after blocks. |
| 6 | [Moderation](moderation.md#from-report-to-decision) | Verify reports, staff scopes, suspensions, appeals and the contents of forwarded reports per destination. |

This is the first set of workflows. Expand it with endpoint, error and
client coverage before making a broader compatibility claim.

### Two-server scenario

Run `bash docs/experiments/mastodon-pair.sh` with Docker and OpenSSL.
The [pair check](experiments/mastodon-pair.sh) creates locked Alice on
`author.test` and Bob and Carol on `reader.test`. Each Mastodon v5.0.4
instance has its own database, Redis, Puma and Sidekiq. Both use a shared
loopback-only Docker namespace. Only the test containers trust the temporary
HTTPS certificates. Mastodon allows the two proxy addresses in this fixture.
The check verifies test mail, loopback isolation, delivery queues and mutual
account resolution. The [Ruby client](experiments/mastodon-pair.rb) then
exercises the REST API over HTTPS using disposable user credentials.

`day` instead of a side puts Elk next to Fedis and [tells a whole day](#m12-18-a-day-with-a-peer-and-elk) in the browser.

Exit or Ctrl-C removes the containers and volumes. After a hard interruption,
set `label` to the complete `fedis.pair=...` value printed at startup and run
`docker ps -aq --filter "label=${label:?}" | xargs -r docker rm -fv`.

1. Establish a baseline with two isolated Mastodon instances. Then put
   Fedis on the author's side and repeat with Fedis on the reader's side.
   Keep Bob and Carol on the same receiving server.
2. Resolve Alice, fetch her actor with a signed request and approve Bob's
   follow. Publish a **new** followers-only post after approval. C06 covers
   local reads and makes no assumption about backfilling remote history.
3. Wait for the post to reach Bob. Confirm that Carol cannot read it in
   her timeline, by direct lookup or via history. An inbox `202` only
   establishes acceptance. Check the recipient's actual view.
4. Repeat delivery after a lost acknowledgement. Expect a single visible
   post with the same object URI. Edit and delete it. Check the remote
   copy and both viewers again after processing finishes.

#### M5-02 reference observations

On the Fedis `e1cb5c2` base with the M5-02 fixture, both peers ran
Mastodon v5.0.4. The bundled Ruby 4.0 Net::HTTP client observed Bob’s
pending request on Alice’s server after 0.169 s and the approved
relationship on Bob’s server after 0.339 s. Alice then published a new
followers-only post. Bob remained a follower throughout.

| Event on author.test | First observation on reader.test | Bob’s home, lookup and history | Carol’s home, lookup and history |
| --- | --- | --- | --- |
| Create | URI in Bob’s home after 0.727 s | One private post, 200, 200 with one version | Absent, 404, 404 |
| Edit | New content on Bob’s lookup after 0.356 s | One updated post with stable reader ID, URI and private visibility, 200, 200 with both versions oldest first | Absent, 404, 404 |
| Delete | Reader status row gone after 0.255 s | Absent, 404, 404 | Absent, 404, 404 |

These are single-run elapsed times from the start of each API action.
They include request and polling costs (200 ms between attempts, 30 s
deadline). The client checked both viewers after each observed post
change, using the original reader ID for lookup and history. These
snapshots cannot rule out transient exposure. The [mixed pair](#m5-21-live-peer-exchange)
adds replay and both Fedis directions.

#### M5-17 Fedis publication to the reference reader

On the Fedis `12f07ad` base with M5-17, run
`cargo test --locked --lib followers_create -- --ignored --nocapture`
with Docker, PostgreSQL 19, Redis 7 and Mastodon v5.0.4. The
[HTTPS fixture](../src/outbound/tests/incoming.rs) captured Fedis's signed
Accept to Bob and the signed Create sent to the shared inbox after
publication. The [isolated reader](experiments/mastodon-create.sh) passed
these bodies to Mastodon's processing worker with a preconfigured Alice.
It applied the Accept and processed the same Create twice. After running
the queued distribution and feed jobs, Bob had one private post in his
home feed and could read it. Carol's feed was empty and her read policy
denied access.

On Fedis, signed Note lookup returned 200 for Bob and 404 for Carol
and the server actor on the same origin. Blocking Bob or removing the
follow also returned 404. This fixture starts with a stored Follow and
replays captured bodies after the reader's HTTP authentication boundary.
See [M5-21](#m5-21-live-peer-exchange) for live HTTP.

#### M5-18 Reference publication to Fedis

On the Fedis `e207ddc` base with M5-18, run
`cargo test --locked --test serve remote_note -- --ignored` with the
same images as M5-17 and port 8080 free. The [isolated publisher](experiments/mastodon-create.sh)
approved Bob's request to locked Alice and serialized her private post
with Mastodon v5.0.4's CreateNoteSerializer. The [Fedis test](../tests/serve.rs)
seeded the accepted follow and replayed the body at the authenticated
inbox boundary, once shared and once personal. Both returned one local
ID. Bob saw the private post and a single history entry over HTTP.
Carol received 404 for both, as did Bob after unfollowing. In a separate
direct Note, an HTML mention of Carol granted her no access. This tests
import and REST reads. See [M5-21](#m5-21-live-peer-exchange) for signed exchange.

#### M5-20 Fedis deletion on the reference reader

On the Fedis `a49a934` base with M5-20, the M5-17 command also captured
a signed Delete sent to the same shared inbox after an edit and unfollow.
The isolated Mastodon v5.0.4 processing worker applied that body to the
imported Create. The status was gone, Bob's home feed was empty and
Mastodon retained a tombstone for Alice and the exact Note URI. The test
checks the Update separately on Fedis. See [M5-21](#m5-21-live-peer-exchange) for live HTTP.

#### M5-21 Live peer exchange

On the Fedis `9469a55` base with M5-21, repeat the isolated pair with
one Mastodon v5.0.4 instance and one Fedis test build. The first argument
selects the Fedis side. Run from the repository root on Linux with glibc,
GNU tar, jq, Rust (tested with 1.100.1) and the Docker prerequisites above.

```sh
for side in author reader; do
    for layout in combined split; do
        bash docs/experiments/mastodon-pair.sh "$side" "$layout" || exit 1
    done
done
```

Both directions matched C04 in `actors` mode. WebFinger returned 200,
the expected subject and an ActivityPub self link. Alice's unsigned
actor read returned 401 and the signed lookup resolved the same locked
actor. Bob followed, Alice approved and the [Ruby 4.0 client](experiments/fedis-pair.rb)
waited for the active relationship on the reader before publication.

The proxy withheld the first Create's 202. On the Fedis author it killed
the sending process before completion, leaving a one-minute lease to
expire. On the Mastodon author, Sidekiq retried after a 502, with the
Fedis reader restarted between the first import and the retry. In
`combined` the API restarted with the worker. In `split` the worker
restarted in a separate process while the API stayed up.

| Direction | Fedis layout | First Create | Replay | Update | Delete |
| --- | --- | ---: | ---: | ---: | ---: |
| Fedis → Mastodon | combined | 1.541 s | 60.099 s | 1.035 s | 1.011 s |
| Fedis → Mastodon | split | 2.151 s | 60.916 s | 1.835 s | 0.605 s |
| Mastodon → Fedis | combined | 0.402 s | 25.019 s | 0.401 s | 0.202 s |
| Mastodon → Fedis | split | 0.402 s | 16.813 s | 0.401 s | 0.402 s |

These single-run waits start after lookup of the published URI, after
the first view checks and any reader restart for replay, and after the
edit or delete API response respectively. Polling used 200 ms
intervals and a 90 s event deadline. The client matched the exact
activity ID to completed Mastodon processing jobs or committed Fedis
inbox jobs. It checked the same Create ID twice and the same Note URI
through deletion.

- Both directions matched on lookup and history. After each Create,
  Bob saw one private post with the same reader ID and one revision.
  After Update he saw the new text and both revisions oldest first.
  After Delete both reads returned 404. Carol received 404 for both
  reads throughout. These observations cannot exclude transient access.
- On Mastodon, Bob's home contained one matching post until deletion
  and Carol's contained none. Fedis recorded no recipient effect for
  Carol. Its home timeline remains untested until M6.
- The [Fedis test process](../src/outbound/tests/pair.rs) uses the real
  HTTP routes, verification, delivery worker and inbox handlers. It
  supplies test-only DNS routing and certificate trust, invokes signed
  discovery directly and uses the production queues for all receipts
  since migration 0122. The `author` and `reader` runs passed against
  Mastodon v5.0.4 without a test-only dispatcher. See the earlier
  [ordinary worker probe](#m9-24-private-create-dispatch).

#### M9-24 Private Create dispatch

Run `bash docs/experiments/mastodon-pair.sh ordinary-reader` with the
[M5-21 prerequisites](#m5-21-live-peer-exchange). In this combined run
on base `61cffe2`, Mastodon v5.0.4 approved Bob's follow. The fixture
processed Accept and stopped claiming inbox jobs before Alice published
one followers-only Note. The proxy passed through the 202 without
forcing replay. Fedis used `run_federation_worker` with the isolated
transport and no restart.

The client matched the Create activity ID and Note URI and polled every
200 ms for up to 90 s. The command exited with a timeout. One matching
receipt still had a due `inbox` job with no lease and generation zero.
[Claims](../migrations/0028_job_leases.sql) increment that generation.
There was no imported post. On that base [run_queues](../src/jobs.rs)
skipped `inbox`, so the worker never claimed the job to call `fedis.import_note`.
The post and history probes for Bob and Carol could not run in this
mode. In a separate `reader` control, manual dispatch imported the
first Create in 0.402 s. Bob read the post and one revision and Carol
received 404 for both.

With [M9-24a](tasks/m9.md#m9-24a) on base `0f88b1c`, the same
`ordinary-reader` command observed completion after 1.405 s. The
[probe](experiments/fedis-pair.rb) records receipt IDs and activity
digests in the disposable database to track job removal after raw
envelope cleanup. Bob read one private post and a single matching
history entry. Carol received 404 for both requests. This run covers
one Create after fixture-assisted follow approval. It excludes home
timelines, Updates and Deletes.

In v0.4.1 the `ordinary-reader` fixture leaves the entire inbox to the
production worker. With Mastodon v5.0.4, the relationship API showed
approval after 1.291 s. The private Create completed after 0.202 s.
Bob could read one version and Carol had no access. This run used the
combined server and worker.

### M7-05 reply parent identity

On the Fedis `23b0e80` base, the [mixed pair](experiments/fedis-pair.rb)
passed with Mastodon v5.0.4 in both directions. Run
`bash docs/experiments/mastodon-pair.sh author` and repeat with `reader`
for the combined layout. Alice published a public parent followed by a
followers-only self-reply. Before and after editing the reply, Bob saw
the receiving server's ID for that parent in `in_reply_to_id`. Carol
could read the parent and received 404 for the reply. This exercise
covers an already delivered public parent. Fedis omits protected parent
URIs on outbound Notes as described in [reply context](posts.md#reply-context-in-m7-01).

### M7-05a reaction cycles

Run `bash docs/experiments/mastodon-pair.sh author` and repeat with
`reader`. With migration 0061 on the Fedis `f993a90` base, the
[mixed pair](experiments/fedis-pair.rb) passed in both directions against
Mastodon v5.0.4. Bob favourited and boosted Alice's public parent twice,
undoing each operation before repeating it. Alice's server returned
one and then zero for each corresponding count on each cycle.
`tests/serve.rs` checks stale Undo handling separately in Fedis.
The migration 0122 rerun used the ordinary worker and an already delivered Note.

### Outgoing HTTP signatures

On the Fedis `cfb9cd7` base with M5-08a, run
`cargo test --locked --lib mastodon_signatures -- --ignored` with Docker,
PostgreSQL 19 and the Mastodon v5.0.4 image. The isolated TLS fixture
captured an actor GET with an encoded query and two inbox POSTs per
configured origin. The [comparison](experiments/mastodon-signatures.rb)
verified signatures and body digests against the published instance key
using Mastodon's `HttpSignatureDraft` on the default port and
`SignedRequest::HttpMessageSignature` with Linzer on port 8443.
After a dropped response the caller retried with identical activity
bytes and a fresh signature in both formats.
Acceptance by a running Mastodon inbox remains untested.

## M11-08a local images on Mastodon

Run [`bash docs/experiments/mastodon-image.sh IMAGE`](experiments/mastodon-image.sh)
with Docker, OpenSSL and an image built from the [Dockerfile](../Dockerfile).
It starts Fedis with a worker, PostgreSQL 19 and the pinned Mastodon v5.0.4 on
one isolated loopback. Alice sets a JPEG avatar and publishes a JPEG photo and
a PNG with transparency through the client API.

Fedis announced `image/jpeg` for the avatar, the photo and its preview, and
`image/png` for both files of the other image. Mastodon downloaded all of them
over HTTPS and serialized both attachments as `image`. The photo kept
1600 × 1200 pixels and the other image its alpha channel, each also in
Mastodon's own small rendition. The check passes actor and post to Mastodon's
services directly. The [pair](#two-server-scenario) covers signed fetches and
delivery. No Mastodon page was opened in a browser.

## M11-12a replies on profiles

Run [`bash docs/experiments/mastodon-replies.sh`](experiments/mastodon-replies.sh)
with Docker and OpenSSL. It asks the pinned Mastodon v5.0.4 which posts remain
with `exclude_replies` and `only_media`, for a visitor and for another member.

| Reply by Alex | Stays with `exclude_replies` |
| --- | --- |
| To their own post, and to that reply | Yes |
| To their own post, deleted since | Yes |
| To Sam, and to their own reply to Sam | No |
| To Sam below Alex's own post | No |
| To Sam's deleted post, or to their own deleted reply to Sam | No |
| To an unknown post | No |
| To their own boost of Sam | No |

Boosts stay as well. The Rust tests `profile_parts` and `remote_profile_parts`
give the same results on Fedis. One difference is intentional. If a thread
arrives backwards, Mastodon's source settles only the direct reply once a parent
is known. Fedis takes the whole rest of the thread along.

## M11-12b remote profiles

A test build of Fedis read two people from the pinned Mastodon v5.0.4 over HTTPS in
one isolated network. The first had 73 posts with replies to somebody else, public
and unlisted threads, boosts of posts and of replies, four pictures, followers-only
replies and a deleted reply. The second had two posts and then 70 replies. We compared
address, audience, boosted post, number of files and order with what Mastodon shows a
visitor.

| Part | Mixed, 66 visible | Two posts and 70 replies |
| --- | --- | --- |
| With replies | Same | Same |
| Media | Same | Same |
| Posts, first visit | 19 later posts of two threads missing, one reply too many | Same, after an empty page |
| Posts, second visit | One reply too many | Same |

A thread joins the posts only once its beginning is here. Both threads began on the
last outbox page. The reply too many answered a post that was deleted later. Mastodon
then sends `"inReplyTo":null`, although it still treats the post as a reply itself.

Fedis's web client and Elk v1.0.1 showed all posts of each page in Chromium 161. Elk
takes an empty page for the end. "Posts" of the second person stayed empty there until
"With replies" had loaded them. Unlisted boosts are still not imported. We did not run
Mastodon for Android.

## M8-15 notification client fixtures

Fedis 0.1.0 at `671c9d2` with these tests, PostgreSQL 19, `one.test`,
English, one direct mention. Use the [pinned client sources](notifications.md#push-privacy-and-client-compatibility).
We supplied grants and device keys locally. Registration here tests the
subscription request after login and key discovery. Each payload probe
starts independently, even when registration fails.

| Client | Registration against Fedis | Display, tap and actions for the generic mention |
| --- | --- | --- |
| Mastodon web v5.0.4 | Its [web route](https://github.com/mastodon/mastodon/blob/v5.0.4/app/javascript/mastodon/actions/push_notifications/registerer.js#L24-L34) returned 404. | The pinned worker requested detail with `Bearer undefined`. With a simulated 401 it displayed the generic title, body and icon, offered no quick actions and asked to open `/notifications` on tap. Navigation alone grants no inbox access. |
| iOS `6891b7d` | [Standard subscription](https://github.com/mastodon/mastodon-ios/blob/6891b7dfeced1dfca5161ed918dd48210a059dc4/MastodonSDK/Sources/MastodonSDK/API/Mastodon+API+Push.swift#L157-L195) with `data.policy=followed` returned 200 and retained the policy. | The required string `access_token` is absent. The extension would return original content before replacing text, setting the badge or attaching plaintext. No decoded tap or action tested. |
| Android `4f503d6` | [Standard mode requires API level 4](https://github.com/mastodon/mastodon-android/blob/4f503d66bb5a67cd34895325ca41b5e5c6eb03dd/mastodon/src/main/java/org/joinmastodon/android/api/PushSubscriptionManager.java#L221-L227). The original fixture omitted the API level. Level 3 also falls below this threshold. The resulting `standard=false` request returned 422. | The model accepts this mention without a token. The receiver uses local account authorization for detail. Generic text remains in both branches. A successful lookup adds the notification to the account tap intent, enables favourite and, on Android N+, reply. Direct posts have no usable boost intent. Failed lookup leaves an account intent without the item or actions. |

**Android policy mismatch.** Forcing `standard=true` in the
[Android request layout](https://github.com/mastodon/mastodon-android/blob/4f503d66bb5a67cd34895325ca41b5e5c6eb03dd/mastodon/src/main/java/org/joinmastodon/android/api/requests/notifications/RegisterForPushNotifications.java)
returned 200 but top-level `policy=followed` became `all` in M8-15.

**M9-22 retest.** On PostgreSQL 19 with the same reduced Android fixture,
`standard=false` still returned 422. With `standard=true`, registration
and update retained `followed` on GET. A conflicting `data.policy=all`
returned 422 on both requests and left the subscription unchanged.
A direct mention queued zero push attempts before the recipient followed
the sender and one after. Existing subscriptions stored as `all` need an
explicit update if a restriction was intended. Device behavior remains open.

**Local authorization.** Over loopback HTTP, the same mention appeared
in the v1 list and v2 groups (plain, grouped favourites and mention-only
queries) with `read:notifications`. Its numeric push ID selected a v1
detail with a matching string ID. Missing authorization gave 401,
`push` alone 403 and notification read access 200. Favourite returned 403
with either narrow grant and 200 with local `read write`. Fedis requires
`write` and status read access for favourite and boost. Reply needs
`write:statuses` or `write`. Reply and boost were not submitted here.
A client must supply local authorization for these reads and writes.
Keep the [token omission](#intentional-security-differences).

**Reproduce** with Docker, loopback port 8080 free, Node 26.15.1 and
Mastodon v5.0.4 in `.reference/mastodon`.

```sh
cargo test --locked --lib push:: -- --ignored
cargo test --locked --test serve notification_clients -- --ignored
node docs/experiments/notification-clients.mjs
```

The [push test](../src/push/tests.rs) compares decrypted bytes as JSON to
the [shared fixture](experiments/notification-mention.json). Registration
uses reduced JSON requests and a fake resolver. The [Node probe](experiments/notification-clients.mjs)
runs the worker with simulated fetch, display and window APIs. Mobile
results model the pinned field requirements and receiver branches only.
No app build, emulator, OS simulator, background wakeup, lock screen,
provider, actual navigation or device delivery was exercised. Test those
separately on real devices with explicit approval. Other versions,
distribution builds and event types remain untested.

## M9-08a profile suspension

Run `cargo test --locked --lib profile_updates -- --ignored --nocapture`
with Docker. On the Fedis `f35755a` base with M9-08a, a local TLS fixture
captured signed actor Updates for suspension and reinstatement. The
[isolated Mastodon v5.0.4 reader](experiments/mastodon-create.sh) passed
both bodies to its processing worker for an existing remote Alice. The
first set remote suspension and the second cleared it. This checks the
worker's account state. HTTP admission at Mastodon and redistribution
of past posts remain untested.

## Intentional security differences

Record each affected client and version. Keep these cases separate from
unfinished features. A passing security check can still mean a client
workflow is incompatible.

| Case | Required Fedis result | Possible impact |
| --- | --- | --- |
| [Public OAuth client without S256](authentication.md#pkce-requirement) | Reject the request before issuing a code. | An older client may fail to sign in. |
| [Restricted attachment](media.md#who-can-fetch-a-file) | Require proof of access for previews and full files. | A peer fetching anonymously may show the post without its file. |
| [Web Push](notifications.md#push-privacy-and-client-compatibility) | Omit OAuth credentials and private content. | See [M8-15](#m8-15-notification-client-fixtures) for web fallback and mobile limitations. |
| [Name in a restricted post](posts.md#names-in-m12-01) | Never let a name in the text open a private or direct post. | Clients that address people only by text reach followers alone. [M12-02](tasks/m12.md#m12-02) settles direct posts. |
| [Forwarded report](moderation.md#federated-reports) | Limit the evidence sent to each additional destination. | A remote moderator receives less context. |
| [Overlapping domain rules](moderation.md#domain-rules) | Keep the strongest matching restrictions. | A narrower rule cannot relax a parent restriction. |

## Comparing results

- Record case ID, release, Fedis commit, configuration, client version,
  direction and outcome. Distinguish pending, matched, failed and intentional
  differences. Attach a minimal sanitized reproduction to a mismatch.
- Match generated IDs by the objects they represent. Check type, stability,
  URI identity, list order, missing versus null fields, response codes,
  pagination links and parsed event payloads. Redact tokens and private data.
- For asynchronous work, wait for a specific effect with a deadline.
  Confirm processing reached the test event before asserting absence.
  A timeout alone cannot prove that a private post stayed hidden.
- Run fast Rust tests and PostgreSQL integration checks on changes. Use
  isolated live comparisons before releases and when the reference changes.
  Repeat critical cases with [separate roles](architecture.md#deployment).
  Check real mobile clients with their own versions and settings.
- Report the Fedis version and only [verified API capabilities](https://docs.joinmastodon.org/entities/Instance/#api_versionsmastodon).
  Copying the reference's API level would invite clients to use untested
  functionality. Track new reference releases alongside the original results.

### M7-06 Quote authorization

With `bash docs/experiments/mastodon-pair.sh reader`, Fedis Bob quoted a
public Mastodon v5.0.4 Note by Alice. After her server accepted, Carol
read the embedded Note using its Fedis ID. Alice revoked through
`POST /api/v1/statuses/{target}/quotes/{quote}/revoke` with Mastodon's
IDs. Carol then saw the same commentary with state `revoked` and a null
target. See [the request and proof checks](posts.md#remote-quote-requests-in-m7-06).

This covers the requester role and direct signed responses in the pair
worker, including production dispatch in the 0122 rerun. Fedis does not issue
remote authorizations, dereference third-party proofs, accept forwarded
proofs or handle URI-only request echoes and withdrawals. Ordinary Note
delivery carries commentary only. This experiment does not establish
third-party rendering or exchange with peers that already cached the
commentary. The local decision endpoint and policy remain Fedis extensions.

### M7-08 Question exchange

With `bash docs/experiments/mastodon-pair.sh author` and the same command
with `reader`, Fedis and Mastodon v5.0.4 exchanged a private single-choice
Question and an Update switching to multiple choices and replacing one
option. Bob saw the ordered options and an open poll on the same status.
Carol received 404 before and after the edit. The migration 0122 rerun used the ordinary
worker in both directions. End-of-poll updates remain open.

### M7-08a Ballot exchange

The same `author` and `reader` pair runs exercise a vote on red and
another on the newly introduced blue after replacement. In each direction
Alice receives the selected count, Bob sees his selection and the refreshed
total, and Carol still gets 404. The edit clears the old count. Fedis
[rejects ambiguous votes](federation.md#poll-ballots-in-m7-08a) on retained
names. That protection applies at the Fedis authority.

The fixture runs Mastodon's delayed tally worker directly and evicts the
disposable status response from the peer's three-minute cache before the
signed read. Without expiry the peer served the previous poll after the edit
and Fedis rejected the mismatched refresh. The pair verifies the messages
and resulting views. Scheduling and delivery latency remain unmeasured.

### M12-07 Votes of the author

In Mastodon v5.0.4 authors cannot vote in their own polls. The
[validator](https://github.com/mastodon/mastodon/blob/v5.0.4/app/validators/vote_validator.rb)
refuses it, and `Poll#voted?` reports them as having voted. Fedis reports `voted: false`
and accepts such a vote. The web client offers none, other clients can. This
comes from the source of both, no HTTP comparison ran.

### M11-13 Web addresses

With `bash docs/experiments/mastodon-pair.sh author`, Mastodon v5.0.4 stored
`https://author.test/@alice/{id}` as the `url` of a Fedis post. Its
`ResolveURLService` found the post and the profile from their pages and nothing
at the page of a missing post. A post kept under its old address accepted an
edit and disappeared after the deletion. Afterwards its page led nowhere.
The proxy of the pair sends `/@…` to the federation listener for this.

### M12-08 Edits and sources

On 2026-12-25 one client compared 40 cases on Mastodon v5.0.4 and Fedis over HTTP. Each
edit started from a public post with a warning, `sensitive` and a language. Both returned
after an edit exactly what a lookup returned, and `DELETE` differed from the lookup before
it only by `text` in place of `content`. The source of the author was the same, too, with
401 for a visitor and 403 for a token without read access. Both kept the history as it was
after an edit that repeated everything. These answers differ.

| Case | Mastodon v5.0.4 | Fedis |
| --- | --- | --- |
| Edit without warning, `sensitive`, files or poll | Removes them | [Keeps them](posts.md#complete-edits-in-m12-08) |
| Edit without the text | 422, or the warning becomes the text | Keeps the text |
| Warning with `sensitive=false` | Sensitive | As sent, as on publication |
| Empty language or null | Keeps the language | Removes it |
| Invalid language | Ignored | 422 |
| Another `visibility` | Ignored, 200 | 422 |
| Another `quote_approval_policy` | Changes the policy | 422 |
| Source for somebody who can only read the post | 200 with the text | 404, or 403 for a member of the profile |
| Edit or deletion with a token that cannot read | Whole status | Only `id` |
| Fraction of a second in `poll[expires_in]` | Accepted | 422 |

The cases included what the source code of **Elk v1.0.1** and **Mastodon for Android
v2.13.8** sends on an edit. The clients themselves did not run. Before M12-08 Fedis refused
these edits because of `visibility`. Three limits remain.

- Elk always sends the quote policy `public`. Of public and quiet posts it can only edit
  those with this policy, such as its own.
- Elk computes the end of a poll with fractions, so it cannot edit a post with a poll.
- Android omits what its author removed. The warning, the last files or the poll then stay,
  and the answer shows them.

`bash docs/experiments/mastodon-pair.sh author` removed a warning, a language and a poll in
one edit. Mastodon then showed the post without them and with the same text.

### M12-11 Blocks, followers and following

On 2026-12-25 one client sent 56 groups of requests to Mastodon v5.0.4 and Fedis over HTTP.
Both returned the same relationships after following with and without `notify`, blocking,
unblocking and removing, also when repeated, and the same fields as a read. The order of all
three lists, the pages forward and back, cursors after a removal and the status codes of six
scopes were the same as well. Apart from the forms of addresses both sent the same `Reject`
for a removed follower and for a blocked request. The people in the reference hid their
followers and following. These answers differ.

| Case | Mastodon v5.0.4 | Fedis |
| --- | --- | --- |
| Suspended follower or followed person | Stays in the list | Missing, as in the list of blocks |
| Followers of somebody with a block | Empty list | 404, like the profile |
| Following somebody despite a block | 403 | 404 |
| `unblock` or `remove_from_followers` for oneself | 200 | 403 |
| `limit` | 40 by default, larger values up to 80 | 20 by default, 400 above 40 |
| Page that is not full | No `next` link | `next` link to an empty page |
| Blocking somebody on another server | Sends `Block` | Sends only the `Reject` of their follow |
| `reblogs` and `languages` on follow | Stored | Ignored |

An isolated Mastodon v5.0.4 also received the `Reject` in the form of Fedis. It ended a follow
that had been accepted and one that was still waiting.

### M12-12 Mutes

On 2026-12-25 five people wrote the same 66 posts on Mastodon v5.0.4 and Fedis before, during and
after a mute, with boosts, quotes, answers, edits and deletions. The reference ran its jobs
at once. Its Redis channels were compared with open streams of Fedis. 177 of 214 results were
equal. They cover all fields of the relationship, the list with its order and pages, home, lists,
public, hashtag and profile pages, contexts, numbers, quotes, alerts and unread numbers, live
events, a mute that ran out during an open stream, muted conversations and five scopes.
Of the rest, some are known differences without a mute, such as boosts that Mastodon leaves out of
home while the original is near. The others are these.

| Case | Mastodon v5.0.4 | Fedis |
| --- | --- | --- |
| Alerts from before the mute | Deleted for good | Hidden until it ends or lets alerts through |
| Other people's posts that name the muted person, and boosts of their posts, after the mute | Stay missing from home and lists | Return |
| Own posts that name the muted person | Older ones leave home, new ones stay | Stay |
| Open streams at the start of a mute | One `delete` for each post that leaves a feed | Nothing |
| Deletion of a post by a muted person | Not announced | `delete`, as a client can still show the post |
| `duration` or `notifications` with an unknown value | Read as zero or true. A negative time ends at once | 400 |
| Muting oneself | 200 without an effect | 403 |
| Muting a conversation with `write:mutes` alone | 200 | 403, the answer needs `read` or `read:statuses` |
| `limit` of the list above 40 | Up to 80 | 400 |

### M14-01 The role on credentials

`REST::CredentialAccountSerializer` of Mastodon v5.0.4 and `verify_credentials` of Fedis return
the same six fields with the same types in `role`. `permissions` is a decimal string in both.

| Person | Mastodon v5.0.4 | Fedis |
| --- | --- | --- |
| Without a role | `-99`, `"65536"` | `-99`, `"0"` |
| With all the work Fedis supports | `"71412"` | `"5876"` |
| Owner | `"8388607"` | Never. The highest value is `"5876"`. |

The difference of 65536 is `invite_users`, which the reference gives to everybody. `collection_limit` is 10
there and 0 here. `highlighted` is false for staff in Fedis. The reference's own roles set it and show a badge.

Elk 1.0.1 and Mastodon for Android 2.13.8 still sign in as an administrator and as an ordinary person.
`tests/elk.py` ran once with the administrator from `admin create` and once after `admin revoke`. The app signed in
twice in an emulator and stored `5876` and `0` as numbers. With the bits for reports or people it offers filters for
the alerts `admin.report` and `admin.sign_up` in its settings. Fedis accepts these names and
[sends them to appointed staff](notifications.md#staff-alerts).

### M14-02 Instance settings and rules

An isolated Mastodon v5.0.4 rendered both instance documents, `rules`, `extended_description` and
`privacy_policy` with its own serializers, first without any settings and then with markup in every text, one edited rule,
one deleted rule and a suspended contact. Names, types and nesting of the fields below match in Fedis.

| Field | Mastodon v5.0.4 | Fedis |
| --- | --- | --- |
| `title` without a setting | `Mastodon` | The domain |
| `languages` | Always one, the default language of the server | What staff have set, otherwise `[]` |
| `privacy_policy` without a setting | A template dated 2022-10-07 | `{"updated_at":null,"content":""}`, as for `extended_description` in both |
| `description` in v1 | A legacy setting without a page, usually empty | The short description as HTML |
| Markup in the long texts | Markdown. HTML passes through, including `<script>`. | Paragraphs and links. Everything else is escaped. |
| Suspended contact | Stays with `suspended` | `null` |
| `hint` and `translations` of a rule | Editable | Always empty |
| Report naming a deleted rule | Accepted | Accepted |

Fedis has no policy template because it would promise something nobody has decided. `updated_at` has
the reference's format without fractions of a second.
Statistics, thumbnail, icons and source address are still missing.

### M14-03 Addresses of the public pages

`configuration.urls` in `/api/v2/instance` names the pages of the [web client](web-client.md#about-the-instance). The
[v5.0.4 serializer](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/rest/instance_serializer.rb) always
sends five addresses.

| Field | Mastodon v5.0.4 | Fedis |
| --- | --- | --- |
| `about` | `/about` | `/about` |
| `privacy_policy` | `/privacy-policy` | `/about#privacy`, because both are on one page |
| `status`, `terms_of_service` | `null` without a setting | Absent |
| Without the web client | Not possible | `about` and `privacy_policy` are absent, because nobody would answer there |

### M14-05 Reports for staff

On 2026-12-27 an isolated Mastodon v5.0.4 answered its own `/api/v1/admin/reports` with local, federated, closed and
suspended cases. Its report, admin account and rule have no field that Fedis lacks, and the filters, pages and links of
29 requests are the expected values in `tests/serve/cases.rs`. In `account` and `statuses` the same fields are missing as in
every other account and post of Fedis.

| Answer | Mastodon v5.0.4 | Fedis |
| --- | --- | --- |
| `account` of a local report | The reporter | This server with the ID `-99` |
| `account` of a federated report | The profile that signed | Its server |
| Assigned to or closed by a colleague | The colleague | This server |
| `statuses` | All, also restricted and deleted ones | Those that every visitor can read |
| Own reactions in `statuses` | `favourited` and others of the acting person | Absent, as for visitors |
| `email`, `ip` | For local accounts | `null` |
| `ips` of a server or a remote account | `null` | `[]` |
| `forwarded` without forwarding | `null` | `false` |
| `role` of a reported member of staff | Their role | As for everybody |
| Without the right to read any report | 403 | 403 |
| `limit=0`, `limit=x` | 500 | 400 |
| `limit=-2` | Read as 2 | 400 |
| Many posts on one page | Any number | The page ends early and leads on |
| `limit` in links | As sent | The one applied, also the default |
| `PUT` with an unknown category or `null` | 500 | 422 |
| `PUT` with other fields | Ignored | 422 |
| `PUT` with `violation` and never any rules | 422 | Accepted, as in a new report |
| Closing a closed case or opening an open one | 200 | 409 |
| Assigning an assigned case or releasing a free one | 200 | 409 |

### M13-08 A team changes hands

On 2026-12-26 the drill told [a story](../tests/web.py) about a shared profile, twice in Chromium 161 and once each in Firefox 162 and
WebKit 27.2, always with fresh data. Alex owns the team and Kim writes for it. Jo and Sam have profiles of their own.
Sam and the team follow each other. After each step the drill compared what Alex, Jo, Sam and a visitor could do with the
[role defaults](accounts.md#role-defaults) and [the abilities](web-client.md#working-as-a-team) that follow from them. Everything matched.

| Step | Alex | Jo | A private question by Sam alerts |
| --- | --- | --- | --- |
| Alex names the profile, writes for each audience and switches alerts on | Owner | Nobody | Not asked yet |
| Alex invites Jo, who has not accepted | Owner | Nobody | Not asked yet |
| Jo accepts and switches alerts on. Both write. | Owner | Manager | Alex and Jo |
| Jo loses the device, comes back in another browser and ends the old one | Owner | Manager | Alex |
| Jo switches alerts on in the new browser | Owner | Manager | Alex and the new browser |
| Alex takes private mentions away from Jo | Owner | Manager without them | Alex |
| Alex makes an editor of Jo | Owner | Editor | Alex |
| Alex hands the team over, which ends the exception | Manager | Owner | Alex and Jo |
| Alex leaves | Nobody | Owner | Jo |

Public questions reached everybody who was in the team and had alerts on at that time. One to Alex's own profile still
reached Alex after the end.

- **Read.** Each person opened one post for each audience in the client and through the API. The inbox showed the questions that the
  person may read and no others. After the last change Jo found the private ones from before again.
- **Write.** The page about the team, the audiences in the composer and 20 requests to the API agreed. An old membership or
  bearer opened nothing. Sam saw each post once and only the team as its author.
- **Receive.** For each question the drill asked for the subscriptions that the worker would use right now. It does so with the function that
  the worker calls before each request, and brought the message to exactly these browsers. Three questions were still waiting when Jo's
  old browser, Jo's right to read them or Alex's membership ended. None of them was due there any more.

In one more run with a changed build the worker sent by itself, through a local TLS provider to Firefox. Its 18 requests for 12
questions reached the browsers from the table and no other. The three questions could not wait in that run.

Only Chromium has a passkey to lose, so there Jo came back with an email and a recovery code. In the others Jo
signed in with the password and an authenticator app and signed out all other browsers. WebKit refuses alerts. There the drill
registered a device through the API and compared only who would receive something.

The logs and what each browser keeps held no password, code, key, cookie, bearer or address of a device, and no browser kept a private
text. Seven pages passed the accessibility checks on the way. These gaps remain.

- A lost device reads and receives alerts until its person ends it or an owner removes the member. Owners neither see nor
  end the browsers of others.
- An alert that is still on the screen when somebody leaves a team opens the inbox of another profile. It says there that the
  entry is no longer here, not that the membership has ended.
- A private mention by somebody whom the profile doesn't follow waits among the
  [requests](notifications.md#request-handling-in-m8-08) and alerts nobody. That is the default and applies to a team as well.
- No real device, push service or phone took part.

### M12-18 A day with a peer and Elk

On 2026-12-26 `bash docs/experiments/mastodon-pair.sh day` ran twice with fresh servers, each time in Chromium 161, Firefox 162 and
WebKit 27.2 at once. Fedis with its [web client](web-client.md) stood on the author's side, Mastodon v5.0.4 on the reader's
side and Elk v1.0.1 beside them, all in one network without a way out. Alex approves followers by hand. Sam, on the same
server, and Bob, on Mastodon, follow Alex. Kim is only named. Lee, Carol on Mastodon and a visitor know nobody.

After each step the [story](../tests/day.py) opened the post as everybody in the client and in Elk, read it through the API of
both servers and counted it in each home. All of them agreed.

| Written by Alex | Can read it | Have it in home once |
| --- | --- | --- |
| Public or quiet public | Everybody | Alex, Sam, Bob |
| To followers, also with a poll, a photo or from Elk | Alex, Sam, Bob | Alex, Sam, Bob |
| To followers and Kim | Alex, Sam, Bob, Kim | Alex, Sam, Bob |
| Private mention of Kim | Alex, Kim | Alex |
| Private mention of Bob | Alex, Bob | Alex, Bob |
| To followers, after Alex has blocked Sam and Bob | Alex | Alex |
| Deleted | Nobody | Nobody |

A reply by Sam to his followers reached Alex and not Bob, who follows only Alex. The private answer of Kim stayed with Alex and
the one of Bob with Alex as well. The file of the photo opened for Sam and neither for Kim and Lee nor for the visitor. A quote by Sam named the quoted
post to nobody until Alex had agreed. Votes from both servers added up. A mute by Alex took Sam's reply out of Alex's home and changed
nothing for Sam.

Each kind of write lost its network twice. First the whole browser was offline, so nothing left it. Then the server did what was asked
and only its answer got lost. Every post existed once afterwards and had the audience that was chosen.

| Write | What the client does after a lost answer |
| --- | --- |
| Post, reply, quote, poll, photo, correction | Keeps the text and says so. The next attempt finds what is there. |
| Follow, mute, block, vote, like, boost, save, decision about a quote | Finds out by itself that it has arrived |
| Approval of a follower, deletion | Asks to try again. The next attempt succeeds, or the live connection was faster. |
| Upload | Offers "Try again" and sends the file once more. Fedis removes the first one later. |

A like from Elk appeared in the client and could be taken back there. A post for followers from Elk had the same readers as one
from the client. On Elk's side two things need care. It shows no composer to a new profile until somebody has moved between two pages, and
in Chromium it waits for a language model, which never answers without a network.

### M12-17 Single lists

On 2026-12-26 an isolated Mastodon v5.0.4 and Fedis received the same requests for single lists. The
status and fields of 52 groups were compared: reading, changing and deleting with and without a token,
with other scopes and by somebody else, with unknown and malformed IDs, partial and invalid settings,
the members after an unfollow, a new follow, a block and a mute, two pages of them, and
everything around the end of a list. All agreed except for this.

| Case | Mastodon v5.0.4 | Fedis |
| --- | --- | --- |
| Title with 101 to 256 characters | Accepted | 422 |
| `exclusive=maybe` | True | 422 |
| Unknown field | Ignored | 422, as when creating a list |
| Somebody whose approval is still open | Joins the list | 422 until the follow is active |

Its source code shows two more differences. `app/lib/feed_manager.rb` applies `exclusive` and the reply rule to each post when
it arrives, so a change leaves older posts where they are. Fedis applies both
[whenever it reads](timelines.md#one-list-in-m12-17). `app/models/list.rb` allows 50 lists for each account. Fedis has no such limit.

### M12-16 Hashtags and following from elsewhere

On 2026-12-26 Mastodon v5.0.4 and Fedis ran in one loopback network, as in
[mastodon-pair.sh](experiments/mastodon-pair.sh), but with the [web client](web-client.md#arriving-from-another-server) in Fedis and a browser beside them.

A visitor opened a profile on Mastodon, chose "Follow" and entered a handle on Fedis. Mastodon's page read the
template from the WebFinger answer in the browser and led to the same profile in Fedis. Nobody was
followed until somebody pressed "Follow" there. Mastodon stored the follow and Fedis its answer. Fedis then
opened a handle, the address of a profile and both addresses of a post it had received. It found
nothing for an unknown person or post, a server without an address or one that was down. After a
rule had blocked Mastodon, neither the search nor a handed over address found anything, and no request reached it.

`GET /api/v1/tags/{name}` and the two commands gave the same status and fields except for this.

| Case | Mastodon v5.0.4 | Fedis |
| --- | --- | --- |
| `Café` | Named as in the request, `url` ends in `cafe` | Named `café`, `url` ends in `caf%C3%A9`. The accent [distinguishes hashtags](timelines.md#hashtag-feeds-in-m6-07). |
| `id` | Number, empty without a use | The normalized name |
| `history` | Seven days | Empty |
| Invalid token | 200, as for a visitor | 401 |
| WebFinger link `https://w3id.org/fep/3b86/Create` | Leads to `/share` | Missing |

### M12-15 Requests and policy

On 2026-12-26 five people wrote, liked, followed and quoted on Mastodon v5.0.4 and Fedis in the same order,
while one of them read and decided. The reference ran its jobs at once. 57 of 67 results were equal. They cover
both versions of the policy with JSON and forms, five scopes, the fields of a request, counts and the summary,
what others may read, `accept`, `dismiss` and the bulk forms with stale IDs,
`merged`, the live event, entries after a decision, quotes, limited people, bots and each of the three
actions. The rest is this.

| Case | Mastodon v5.0.4 | Fedis |
| --- | --- | --- |
| Unknown action for a rule, or `null` | 500 | 422, and nothing changes |
| `filter_bots=false` or `0` in a form | Read as yes | No |
| Last page of requests | No `next` | `next` leads to an empty page, as in every list of Fedis |
| Deleted post that began a request | The request keeps its ID | The next entry gives it a new one |
| Request of a person after a mute has ended | Gone | Returns |
| More than 100 requests in the summary | Counted | 100 |
| More than 256 IDs at once | Accepted | 422 |

`tests/serve/requests.rs` repeats it on Fedis and adds teams, pages with 300 people, and decisions
while entries arrive.

### M12-14 Posts that name a blocked person

Mastodon v5.0.4 [leaves out](https://github.com/mastodon/mastodon/blob/v5.0.4/app/lib/feed_manager.rb#L510-L518)
of home and lists what names somebody the reader has blocked or muted, and it sends no alert about a
mention in such a post. Fedis did so only for a mute and now does it for a block as well. As with
a mute, these posts return after the block has ended, while Mastodon does not restore them.
`posts_that_name_a_blocked_person` and `alerts_that_name_a_blocked_person` in
`tests/serve/mutes.rs` cover it. The comparison with Mastodon was made in its source, not with a running instance.

### M12-01 Local mentions

On 2026-12-24 four synthetic people wrote to each other through the services of an
isolated Mastodon v5.0.4 with jobs run inline. `tests/serve.rs::local_mentions`
repeats the steps on Fedis.

| Case | Mastodon v5.0.4 | Fedis |
| --- | --- | --- |
| Reply without a name | No mention, no alert | Same |
| `@Alice`, `@alice@{own domain}`, a name twice | One mention with ID, username, `acct` and page, one alert | Same |
| Own name | Mention, no alert | Same |
| Name added by an edit | Mention and alert | Same |
| Name removed, then added again | The alert stays, no second one | Same |
| Suspended person, or one the author blocks | No mention | Same |
| Somebody who blocks the author | Mention, no alert | No mention |
| Mentioned person who has a block with the reader | Listed | Left out, as for remote people |
| Stranger named in a private post | Mention, alert and lasting access | Nothing |
| Follower named in a private post who unfollows | Keeps access | Loses access |
| Direct post | The text selects the recipients, a stranger's alert is filtered | The same since [M12-02](#m12-02-private-mentions), or `recipient_ids` select them |
| Name removed from a direct post | Leaves `mentions`, keeps access | Stays in `mentions`, keeps access |
| `@alice/`, `„@alice“` | Mention | Plain text, as for remote handles |

**Elk v1.0.1** (`ace6a4c`, Chromium, `https://elk.test`). A mention by Bob arrived live
and in the list of mentions with both names. The answer went out as `@bob @carol yes
please` and alerted both once. The private mention opened for Alex, and Carol got 404.

**Mastodon for Android v2.13.8** (`12a3700`, githubDebug, Android 10 emulator without
network, set up as in [M10-18](#m10-18-android-profile-round-trip)). At first the
Notifications tab reported that `createdAt` was missing in an account and showed
nothing. With complete accounts it listed the mention and, for a followed sender, the
private mention under that name. Reply started with `@bob @carol`, and both were
alerted once. Lock screen and push remain with [M9-23](tasks/m9.md#m9-23).

### M12-02 Private mentions

On 2026-12-25 `bash docs/experiments/mastodon-pair.sh author` held a private conversation
between Alice on Fedis and Bob, Carol and Dave on Mastodon v5.0.4. All three were asked
for each post through the API.

| Step | Result on Mastodon |
| --- | --- |
| Alice names Bob and Carol, once more with the same key | One post for both as `direct` with all names. Dave gets 404. |
| Alice writes to Bob by ID | Bob reads it, Carol and Dave get 404 |
| Bob answers, Alice answers both | The same thread and conversation for Bob and Carol |
| Alice removes Carol's name and adds Dave's | Both see the edit, Dave still gets 404 |
| Alice deletes a post | 404 for everybody |
| Private post naming Carol, who does not follow | Bob reads it as a follower, Carol gets 404 |
| Private post with Carol's ID | Carol reads it, without her name until an edit adds it |
| One name is unknown, or Alice blocks one person | 422, nothing arrives |

Carol does not follow Alice, so Mastodon keeps the mention as a notification request.
Mastodon binds a delivery to the owner of an inbox only under `/users/{name}/inbox`.
Without her address in `cc`, Carol got 404 for the private post at
`/ap/users/{id}/inbox`. [Our copies](federation.md#private-recipients-in-m12-02) name her.

| Case | Mastodon v5.0.4 | Fedis |
| --- | --- | --- |
| Unknown name in a direct post | Stays text, the others receive the post | 422 for the whole post |
| Direct post without any name | Visible to its author only | 422 |
| Name added to a direct post by an edit | Gets access | Stays text |
| Name of a stranger in a private post | Gets access | Stays text |

**Elk v1.0.1** answered a private mention of Bob to Alex and Carol with `@bob @carol
gladly`, `visibility=direct` and no field unknown to Mastodon. Both received it. A new
post to `@dana@peer.test @boob` showed the reason for the 422. Without the second name it
went to Dana alone.

**Mastodon for Android v2.13.8**, set up as for M12-01, did the same with `@bob @carol yes`
and showed the reason in its dialog with "Retry". Both clients take the names from
`mentions`. Posts from other servers returned none until
[M12-02a](#m12-02a-names-in-remote-posts).

### M12-02a Names in remote posts

On 2026-12-25 `bash docs/experiments/mastodon-pair.sh reader` let Alice on Mastodon v5.0.4
name Bob on Fedis, Dana on a third server and Erin, whom Fedis does not know. Both servers
were asked for `mentions` after each step.

| Step in a public, a private and a direct post | Mastodon, the author's server | Fedis |
| --- | --- | --- |
| New post | Bob, Dana, Erin | Bob, Dana |
| The edit names Bob, Carol and Erin | Bob, Carol, Erin | Bob, Carol. Carol gets 404 unless the post is public |
| The edit names Dana only | Dana | Dana in the public post. The other two keep their last version |
| Deletion | Gone | 404 |

The same kinds of Notes then went to a single Mastodon v5.0.4 without a network, as the
receiver. `src/outbound/tests/incoming/remote_mentions.rs` holds the cases for Fedis.

| Case | Mastodon v5.0.4 as the receiver | Fedis |
| --- | --- | --- |
| Link of Alex with the name of Carol | Alex | Same |
| The same person twice, a list of types | One mention | Same |
| No link, a script | Nobody | Same |
| Unknown person | Asks their server, nobody without an answer | Nobody until they are known |
| Local person added to a private or direct post by an edit | Gets access | Named, 404 |
| Local person removed from a private or direct post by an edit | Sees the new text | The edit does not count |
| Tag without an address in a direct post | Named, gets access | Named, 404 |
| Same text with other names | Other names, no new version | Same |
| 40 tags | 40 mentions | The first 16 |
| Page of a local profile, `http` or a fragment in the link | Finds the account | Nobody |
| Suspended person, or one with a block | Listed | Left out, as in local posts |

**Elk v1.0.1** and **Mastodon for Android v2.13.8**, set up as for M12-01, answered a
private mention and a public post of Rob on another server. Both started with
`@rob@peer.test @carol @dana@third.test`, and the answer named all three. Carol could read
it. Erin was unknown and stayed out.

### M12-05a Quote approval

On 2026-12-25 Mastodon v5.0.4 and Fedis gave the same `quote_approval` in 162 cases. They
cover the policies `public`, `manual` and `nobody` with all four audiences and 19 values of
`interactionPolicy` on public and unlisted remote posts, for the author, a follower, somebody
the author follows and a visitor. Mastodon has no `manual` policy for its own posts, so its
bits were set directly. Its source code shows these other differences.

| Case | Mastodon v5.0.4 | Fedis |
| --- | --- | --- |
| Quote where the answer is `denied` | 404 | 422 |
| Quote of an own post for followers in a public post | Becomes a post for followers | Stays public, others see `unauthorized` |
| Quoted post is deleted | `deleted` | `unauthorized`, as for any post that is not visible |
| Reader blocks the author | Post visible, quote refused | Post not visible |
| Quote waits for the author | `quoted_status` is null for everybody | The author sees it with `decisions` |
| Remote post for followers with an open policy | Answers by the policy, refuses the quote | `denied` |

`bash docs/experiments/mastodon-pair.sh reader` changed the policy of a Mastodon post to
`nobody`, `followers` and `public`. Fedis showed the same groups each time. The `author`
direction sent two requests from Mastodon to a quiet Fedis post with the policy `manual`.
The author found both in the notifications together with the quoted post, approved one and
refused the other. Mastodon then showed `accepted` and `rejected`.

### M12-03 Links in local posts

On 2026-12-25 the `TextFormatter` of Mastodon v5.0.4 and `fedis.text_html` turned the same
113 texts into HTML. Apart from the address of a person on another server, 95 results were
equal to the byte after normalizing the case of hashtag addresses. They include brackets,
quotation marks, punctuation, ports, international domains, `javascript:` and markup. The
other 18 differ as follows. `text_becomes_html` in `src/jobs/tests/links.rs` holds the cases
for Fedis.

| Text | Mastodon v5.0.4 | Fedis |
| --- | --- | --- |
| `https://example.com/a"b`, `/a\b`, backtick or invisible character in an address | Part of the link | The link ends before it |
| `https://example.com/<b>` | No link | The link ends before `<` |
| `https://example.com?`, `/a…` | Part of the link | Stays outside |
| `https://example.com@example.org/`, `https://example.com:x` | Links `https://example.com` | No link |
| `HTTPS://EXAMPLE.COM/`, `https://xn--fiqs8s.xn--fiqs8s/` | Rewrites the host | As written |
| `xmpp:` address | Link | No link |
| `(#tag)` | No link | Link, since Fedis finds the hashtag |
| `#a·b`, `#हिन्दी` | One hashtag | Up to the first character that Fedis does not count as part of it |
| `#café` with a combining accent | The address keeps it | The address has the normalized name |

Unlike Mastodon, Fedis has no list of domain endings. `https://one.test/` is a link here
and plain text there.

`bash docs/experiments/mastodon-pair.sh author` sent a public post with a name, an address and a
hashtag to an isolated Mastodon v5.0.4. Its API returned the same three links and no other
element than Fedis.

### M14-08 Accounts for staff

On 2026-12-27 an isolated Mastodon v5.0.4 answered 94 requests for its own admin account lists in both versions, 25 lifts
of every kind and 21 actions with every documented field. Its account and role have no field that Fedis lacks, except those that
are missing in every other account of Fedis. Pages, links and codes are the expected values in `tests/serve/accounts.rs`.

| Request | Mastodon v5.0.4 | Fedis |
| --- | --- | --- |
| `email`, `ip` as filter | Finds local accounts | Nobody |
| `pending=true`, `status=pending` | Every local account, also suspended ones | Nobody, because nobody waits for an approval |
| `sensitized=true` in the first version | Ignored | Works |
| `remote=false`, `staff=false` | Read as true | Read as false |
| `username=%`, `username=_nn` | Wildcards | Ordinary characters |
| `by_domain=PEER.test` | Nobody | As in lower case |
| `role_ids[]` in page links | Missing, so the next page has no filter | Repeated |
| `limit=0`, `limit=x` | 500 | 400 |
| `email`, `ip`, `ips` of a local account | Shown | Empty |
| `ips` of a remote account | `null` | `[]` |
| `disabled` | The only login of the profile | No member of the profile can sign in |
| `disable` for a remote account | 500 | 422 |
| `disable` once more | 200 and another strike | 404 |
| `enable` for a login disabled by an operator | Enabled | 200, but it stays disabled |
| An unknown field in an action | Ignored | 422 |
| Cases about the account after an action | Closed, except after a warning | Open, one named by `report_id` with a new revision |
| Action against somebody with a higher role | 403 | Allowed with the grant for the account |

### M14-12 Moderation warnings

An isolated Mastodon v5.0.4 instance returned the same notification and
warning fields as Fedis for v1 entries and v2 lists and detail. Both use an
ungrouped entry, the affected profile for the sender and target, decimal
string IDs, `null` for an absent appeal and `text` and `state` for a pending
appeal. Both add `fallback` with `title`, `summary` and `description` when
the client sends `supported_types[]` without `moderation_warning`. See the
[v1 serializer](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/rest/notification_serializer.rb),
[v2 serializer](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/rest/notification_group_serializer.rb)
and [warning serializer](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/rest/account_warning_serializer.rb).

Fedis returns empty warning text to keep the staff note private. An appeal's
author reads its text, and other eligible owners get its state with empty
text. `status_ids` names the post acted on for a post decision. The reference
can include reported posts on an account decision. The ordinary Fedis account
fields also apply inside the warning. For the limited profile in this check,
Fedis included `limited` and left out `discoverable`, `feature_approval`,
`group`, `header_description`, `hide_collections`, `indexable`,
`last_status_at`, `noindex`, `roles`, `show_featured`, `show_media` and
`show_media_replies`. The fallback uses Fedis wording. Its link and the
reference's strike path open the same mailed-code page at `/appeal`.

Unmodified Elk v1.0.1 signed in to the disposable Fedis instance and fetched
the v1 warning. It sends no `supported_types[]` in that request, and its
notification card renders neither this warning type nor an appeal link.
The warning also appeared in Fedis's inbox. [Elk's notification card](https://github.com/elk-zone/elk/blob/v1.0.1/app/components/notification/NotificationCard.vue)

Mastodon for Android v2.13.8 built from `12a3700` accepted the actual
Fedis v1 entry, v2 page and v2 group detail in an offline Android 35
emulator. A local fixture passed the responses to the app's notification
models and moderation card. It selected the limited-account text and its
Learn more button opened the expected `/disputes/strikes/{id}` browser
intent. An isolated HTTPS browser followed that route to `/appeal`.
The probe covered notification parsing and the browser intent. Device push
delivery and the Android app's sign-in were outside this probe.
[Android notification card](https://github.com/mastodon/mastodon-android/blob/v2.13.8/mastodon/src/main/java/org/joinmastodon/android/ui/displayitems/NotificationWithButtonStatusDisplayItem.java)

### M14-13 Server rules

The Mastodon v5.0.4 container at the digest pinned by
[`mastodon.sh`](experiments/mastodon.sh) and the Fedis 0.8.0 test build
answered the same domain-rule lifecycle on disposable instances. HTTP
reads and successful writes return 200. The entity fields `id`,
`domain`, `digest`, `created_at`, `severity`, `reject_media`,
`reject_reports`, `private_comment`, `public_comment` and `obfuscate`
match on the common path with both scopes and supplied comments. IDs
are decimal strings, names use ASCII IDNA, timestamps are UTC with
milliseconds, and the digest is lowercase SHA-256 of the stored name.
Omitting the level on creation selects silence. Deletion returns
200 with `{}`, and a later lookup returns 404.

Both use descending ID order. `max_id` and `since_id` are exclusive,
and `min_id` selects the closest newer page and ignores `since_id`.
Pagination returns a `prev` link for nonempty pages and a `next` link
for a full page. Fedis writes the applied limit into both links.
The [Fedis test](../tests/serve/domains.rs) walks 1,000 rules in both
directions and checks the search filter in the links.

| Case | Mastodon v5.0.4 | Fedis |
| --- | --- | --- |
| Extra entity fields | Ten fields above | Also `revision` and `source` |
| Omitted comments | `null` | Empty strings |
| PUT with a write-only bearer | Includes stored comments | Includes comments with read access |
| Duplicate or weaker child on creation | 422 with `existing_domain_block` | 409 for a duplicate, and an independent rule for a child |
| Overlap after updating a parent | Longest hostname wins | Strongest level wins, and media and report refusals accumulate |
| Stale `X-Domain-Revision` | Header ignored | 409 on PUT or DELETE |
| Creation on the local domain | Accepted a no-op rule | 422 for the local domain and its ancestors |
| Scoped staff | Federation role covers the list | Live exact-domain grant filters rules and comments |

The reference check used loopback HTTP with synthetic OAuth credentials
and tested rule precedence against its model. It did not run Mastodon's
Sidekiq enforcement. Fedis checked public and home feeds and a home
event stream with stored peer posts, plus cached image reads and signed
Flag delivery using an isolated TLS fixture.

### M14-14 Email domain blocks

The [pinned v5.0.4 container](experiments/mastodon.sh) served the four routes with
disposable users over loopback HTTP. The dedicated `admin:read:email_domain_blocks`
and `admin:write:email_domain_blocks` scopes work for their respective routes in
both servers. Reads and successful writes return 200. Creation returns the same
shape as a detail read. Deletion returns `{}`, and another read or deletion
returns 404. Creating the same canonical domain again returns 422.

Both return decimal string `id`, lowercase ASCII IDNA `domain`, UTC `created_at`
with milliseconds, `history` and `allow_with_approval`. Lists use descending ID
order and exclusive `max_id` and `since_id` bounds. `min_id` starts the closest
newer page. Nonempty pages have a `prev` link, and full pages also have `next`.

| Case | Mastodon v5.0.4 | Fedis |
| --- | --- | --- |
| Staff grant | `manage_blocks` | Live `manage_instance` on the instance |
| `allow_with_approval: true` | Creates an approval-only rule | 422 |
| `history` | Seven days of attempt counts and distinct signup IP counts | Empty array |
| Signup enforcement | Validates the address domain and can check MX hosts | Checks the canonical address domain and its DNS parents at mail request and activation |
| Staff audit | Logs creation and deletion | Also logs successful list and detail reads |

Fedis covers the [admin lifecycle and signup checks](../tests/browser/email_domains.rs)
with synthetic mail and uses [the Instance browser drill](../tests/web.py) for the controls
and public response. The reference probe checked the API and its domain-matching model.
It did not submit a signup to the reference or run its mail delivery.

### M14-15 Audit Log

The v5.0.4 [web route](https://github.com/mastodon/mastodon/blob/v5.0.4/config/routes/admin.rb#L53)
renders an audit log under `/admin/action_logs`. The [API route table](https://github.com/mastodon/mastodon/blob/v5.0.4/config/routes/api.rb#L262-L319)
has no corresponding JSON route. Fedis uses the same web address and
`view_audit_log` permission bit, plus a [Fedis JSON extension](staff-workspace.md#reading-the-log).

| Field or behavior | Mastodon v5.0.4 web log | Fedis Log and extension |
| --- | --- | --- |
| Actor and subject | Staff account, linked target or stored human identifier | Separate acting and audit subject login IDs, with case and profile links where available |
| Action and time | Action and target type with a timestamp and recorded changes | Action, bounded detail and UTC `created_at` |
| Filters | Staff account, action type, and specific target account, domain or tag | Actor and audit subject logins, action and time interval |
| Paging | Descending IDs and page numbers | Descending IDs and exclusive `Link` cursors |
| Access | `view_audit_log` | Live bearer scope and grant per audit subject, with one recorded inspection per page |

The reference comparison uses the pinned [filter](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/admin/action_log_filter.rb)
and [row template](https://github.com/mastodon/mastodon/blob/v5.0.4/app/views/admin/action_logs/_action_log.html.haml).

### M14-16 Staff alerts

The isolated Mastodon v5.0.4 container kept 12 reports about one account and
returned one `admin.report` alert. Its embedded `report` already showed the
case as closed. Two synthetic sign-ups appeared as two individual alerts and
one group, with unread counts of two in v1 and one in v2. Both Fedis and
Mastodon use `ungrouped-<id>` for reports and `admin.sign_up-<hour>` for
sign-ups. The sign-up key works in a v5.0.4 group URL with its dot encoded
as `%2E`. Fedis also accepts the literal dot.

| Field or behavior | Mastodon v5.0.4 | Fedis |
| --- | --- | --- |
| `report` on v1 alerts and v2 groups | Report entity, including current resolution, category, comment, target account and evidence IDs | Same fields, with the case queue's target account visibility rules |
| `account` and group samples for a report | Reporting account | The reporting server, using the same anonymous ID as the queue |
| `admin.sign_up` entity | The new account without an embedded report | Same layout after public activation |
| `supported_types[]=mention` | Fallback with title, summary and null description. The sign-up title counts at most eight sample accounts. | Same layout. The sign-up title counts the whole visible group. Names are escaped and the summary links to the Fedis queue if the web client is offered. |
| Explicitly supported type or omitted `supported_types` | Regular entity without fallback | Same |
| Previously delivered report after role removal | Still readable in the reference probe | Unavailable after the appointment ends |
| People who receive alerts | Users with `manage_reports` or `manage_users` | The designated membership with `read_report` or `moderate_account` on the target, or a live instance appointment |

The reference check used the report HTTP API, the sign-up notification
producer with synthetic accounts, and loopback requests to both notification
APIs. Fedis also checked signed peer reports, verified public activation,
WebSocket delivery and encrypted push to disposable endpoints. The comparison
did not exercise native client rendering or real providers.

### M14-17 Moderation case rehearsal

A separate REST client uses v5.0.4 admin requests against disposable Fedis
data. It reads and assigns reports, limits a profile, closes each case and
suspends the server of a signed Flag. The [staff API contract](staff-workspace.md#a-case-through-a-v504-client)
records which parts of the browser workflow require Fedis extensions. The
route check uses the pinned v5.0.4 source and the earlier endpoint comparisons
on this page. In the rehearsal, the peer is a test ActivityPub actor with its
own key and Fedis serves every REST response.
