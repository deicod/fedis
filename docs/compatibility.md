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
| C01 | Read [instance information](https://docs.joinmastodon.org/methods/instance/) and [OAuth metadata](https://docs.joinmastodon.org/methods/oauth/#authorization-server-metadata) | Both return JSON and `200`. The instance reports API level `12`. OAuth advertises app registration and `S256`. | [Partial](#c01-partial-comparison). Both return 200. No verified API level. |
| C02 | [Register an app](https://docs.joinmastodon.org/methods/apps/#create) and request a `read` token with `client_credentials` | App verification returns `200` and the same app ID without client credentials. Account verification returns `422`. | Intentional enrollment difference. [Verification](#c02-app-verification) matches statuses and credential omissions but lacks three metadata fields. |
| C03 | [Revoke](https://docs.joinmastodon.org/methods/oauth/#revoke) the app token twice | Each revocation returns `200` and `{}`. App verification returns `401` after each attempt. | Matched after enrollment. |
| C04 | Resolve Alice with [WebFinger](https://docs.joinmastodon.org/spec/webfinger/) and fetch the advertised actor without a signature | WebFinger returns `200` in both runs. With `AUTHORIZED_FETCH=actors` the actor request returns `401`. With `none` it returns `200`, the same actor URI and `manuallyApprovesFollowers=true`. | Pending |
| C05 | [Publish](https://docs.joinmastodon.org/methods/statuses/#create) with `visibility=private` and repeat with the same `Idempotency-Key` | Both responses identify the same status by its decimal string ID. Before approval, Bob, Carol and anonymous readers receive `404` on direct lookup. | Pending |
| C06 | Alice [approves Bob](https://docs.joinmastodon.org/methods/follow_requests/) | Bob can read the existing post. Carol still receives `404`. | Pending |
| C07 | Alice edits the post. Bob and Carol request [history](https://docs.joinmastodon.org/methods/statuses/#history). | ID and visibility stay unchanged. Bob sees the edited text and both versions oldest first. Carol receives `404` for history. | Pending |
| C08 | Bob unfollows. Alice deletes the post. | Bob loses access to both post and history immediately on unfollow. After deletion Alice also receives `404` on both reads. | Pending |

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

Remaining differences against the v5.0.4 serializers keep C01 partial.

- [Instance](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/rest/instance_serializer.rb)
  lacks `source_url`, `description`, `usage`, `thumbnail`, `icon`, `languages`,
  `wrapstodon`, `contact` and `rules` in Fedis. Registration is closed and
  `registrations.oauth` is false. Fedis omits `approval_required`,
  `reason_required`, `message`, `min_age` and `url`. No `api_versions.mastodon`
  is verified. Empty `configuration` omits `urls`, `vapid`, `accounts`,
  `statuses`, `media_attachments`, `polls`, `translation`, `timelines_access`,
  `limited_federation` and `collections`.
- [OAuth](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/oauth_metadata_serializer.rb)
  lacks `service_documentation` in Fedis. The [advertised subset](authentication.md#authorization-server-discovery)
  excludes the `create` prompt and scopes without implemented resources.
  Client credentials require operator enrollment.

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

## Next scenarios

| Order | Scenario | What to check on both servers |
| --- | --- | --- |
| 1 | [User authorization](authentication.md#mastodon-5-client-contract) | Complete browser consent with S256, verify the selected profile, deny a wrong verifier and a reused code, then revoke access. |
| 2 | [Federation](federation.md#receiving-an-activity) | Run the two-server scenario below in both directions. |
| 3 | [Timelines](timelines.md#other-timelines-and-mastodon-compatibility) and [streaming](streaming.md#mastodon-5-client-contract) | Check page boundaries, filters and reconnects. Compare WebSocket and SSE events for creates, edits and deletes. Repeat after access changes. |
| 4 | [Posts](posts.md#replies-quotes-and-boosts) and [media](media.md#mastodon-client-contract) | Check replies, boosts, quotes, polls, ordered attachments, edits and the visibility of embedded content. |
| 5 | [Search](search.md#mastodon-client-contract) and [notifications](notifications.md#reading-and-grouping) | Compare result visibility, grouping, filters, read markers and counts before and after blocks. |
| 6 | [Moderation](moderation.md#from-report-to-decision) | Verify reports, staff scopes, suspensions, appeals and the contents of forwarded reports per destination. |

This is the first set of workflows. Expand it with endpoint, error and
client coverage before making a broader compatibility claim.

### Two-server scenario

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

## Intentional security differences

Record each affected client and version. Keep these cases separate from
unfinished features. A passing security check can still mean a client
workflow is incompatible.

| Case | Required Fedis result | Possible impact |
| --- | --- | --- |
| [Public OAuth client without S256](authentication.md#pkce-requirement) | Reject the request before issuing a code. | An older client may fail to sign in. |
| [Restricted attachment](media.md#who-can-fetch-a-file) | Require proof of access for previews and full files. | A peer fetching anonymously may show the post without its file. |
| [Web Push](notifications.md#push-privacy-and-client-compatibility) | Omit OAuth credentials and private content. | A client expecting a token may lose notification actions. |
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
