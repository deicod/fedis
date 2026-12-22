# Authentication and authorization

**Proposal.** A person signs in once. An app receives permission to act for
one selected [account membership](accounts.md#memberships). Keep sessions,
codes and access grants in PostgreSQL so every process sees revocations.
The [PKCE requirement](#pkce-requirement) applies to all public clients.

## One login, two profiles

Jo signs in with a passkey and authorizes a Mastodon app for `@jo`. Jo then
adds `@project` in the same app. The second approval shows the team profile
and Jo's permissions there. Each authorization has its own token. A browser
profile switch changes neither token.

If Jo loses the right to publish as `@project`, revoke Jo's grants and unused
codes for that membership. The personal profile and other team members stay
connected. An app requesting `write` can never override a team restriction.

| Record | Bound to | Lifetime |
| --- | --- | --- |
| Browser session | User and authentication methods used | Idle and absolute timeouts, logout or revocation |
| Authorization request | Browser session, client, callback, scopes, state and PKCE parameters | One short-lived interaction per tab |
| Authorization code | Approved request and selected membership | Short-lived and single-use |
| User token | Client, membership and approved scopes | Until revoked |
| App token | Client and approved app scopes | Until revoked, with no acting user or profile |

## Signing in and recovering access

- **Prefer passkeys.** Allow multiple passkeys per user. Use a maintained
  [WebAuthn implementation](https://www.w3.org/TR/webauthn-2/#sctn-verifying-assertion)
  with user verification required for passwordless login. Verify the configured
  login origin, relying party ID and a fresh, session-bound challenge. Consume
  it once. Store the credential ID and public key with the user.
- **Passwords.** Support email and password. Follow [NIST password guidance](https://pages.nist.gov/800-63-4/sp800-63b.html)
  for length and compromised-password checks. Use [Argon2id](https://cheatsheetseries.owasp.org/cheatsheets/Password_Storage_Cheat_Sheet.html)
  with a unique salt and stored parameters. Rate-limit by login and source
  before expensive work. Use generic failures and bound [blocking work](https://docs.rs/tokio/latest/tokio/task/fn.spawn_blocking.html)
  by both memory and CPU. Release database connections during hashing.
- **Second factor.** When enabled, password login also requires a registered
  security key or an authenticator app. Encrypt TOTP seeds with a key stored
  outside PostgreSQL. [Accept a time step once](https://www.rfc-editor.org/rfc/rfc6238.html#section-5.2)
  using a conditional database update. A verified passkey can complete login
  on its own. A touch-only security key is a second factor.
- **Recovery.** Encourage a second passkey. Issue [single-use recovery codes](https://cheatsheetseries.owasp.org/cheatsheets/Multifactor_Authentication_Cheat_Sheet.html)
  and store only their hashes. Require independent proof such as a verified
  recovery email plus an unused code to replace a lost last factor. A
  [password reset](https://cheatsheetseries.owasp.org/cheatsheets/Forgot_Password_Cheat_Sheet.html)
  alone keeps MFA enabled. After account recovery, revoke the user's sessions,
  grants and pending codes across all profiles, invalidate old recovery links
  and codes, and notify the user. Team owners cannot reset a member's login.

Use an opaque [session cookie](https://cheatsheetseries.owasp.org/cheatsheets/Session_Management_Cheat_Sheet.html)
with a `__Host-` prefix, `Secure`, `HttpOnly`, `SameSite=Lax` and `Path=/`.
Protect state-changing forms against CSRF, including approval and denial.
Rotate the session ID after login or elevation. Require fresh authentication
for changes to factors, recovery addresses or ownership. Signing out of
one browser ends that session. Offer separate controls for connected apps
and for revoking all access.

## Mastodon 5 client contract

The backend needs a small browser flow for login, profile selection and
consent. The app directs the user there and receives an authorization code.

| Request | Behavior to preserve |
| --- | --- |
| `GET /.well-known/oauth-authorization-server` | Publish verified [metadata](https://docs.joinmastodon.org/methods/oauth/#authorization-server-metadata), including `app_registration_endpoint`, scopes, S256 and supported prompts. |
| `POST /api/v1/apps` | Register [one or more callbacks](https://docs.joinmastodon.org/methods/apps/#create). Accept both newline-separated and array forms. Return the client secret on creation. |
| `GET /api/v1/apps/verify_credentials` | Accept [app and user tokens](https://docs.joinmastodon.org/methods/apps/#verify_credentials). Return app details without the secret. |
| `GET /oauth/authorize` | Support [`prompt=login`, `prompt=create`, invitations and `force_login`](https://docs.joinmastodon.org/methods/oauth/#authorize). Return the caller's `state` on approval or denial. |
| `POST /oauth/token` | Support [`authorization_code` and `client_credentials`](https://docs.joinmastodon.org/methods/oauth/#token) with [Basic or form authentication](https://github.com/mastodon/mastodon/blob/v5.0.4/app/presenters/oauth_metadata_presenter.rb#L64-L74). Preserve the code's approved scopes even if the request supplies others. |
| `GET /api/v1/accounts/verify_credentials` | Return the selected profile, subject to [the endpoint's scopes and account state](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/api/v1/accounts/credentials_controller.rb#L3-L13). |
| `GET` or `POST /oauth/userinfo` | Require `profile`. Return the [account's actor URI as `sub`](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/oauth_userinfo_serializer.rb#L6-L14). Keep the login and team roster private. |
| `POST /oauth/revoke` | Check the calling client, revoke its token and remove [associated push access](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/oauth/tokens_controller.rb#L6-L16). Match [revocation responses](https://docs.joinmastodon.org/methods/oauth/#revoke) for repeated requests. |

Test [deprecated account creation](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/api/v1/accounts_controller.rb#L11-L27)
at `POST /api/v1/accounts` separately from OAuth app registration. Cover
unconfirmed and approval-pending accounts without granting normal write access.

### Compatibility boundaries

Validate the registered callback [before redirecting](https://www.rfc-editor.org/rfc/rfc9700.html#section-2.1).
Bind the exact callback used to the code. Handle Mastodon's registered
`urn:ietf:wg:oauth:2.0:oob` display flow separately. Keep requests from
parallel browser tabs independent. Recheck the selected membership on approval.

Mastodon v5.0.4 [disables access token expiry and enables reuse](https://github.com/mastodon/mastodon/blob/v5.0.4/config/initializers/doorkeeper.rb#L30-L56).
Keep the long-lived bearer token contract without requiring refresh support.
Issue a fresh opaque token per approval so devices can be revoked independently.
Compare repeated authorizations and app revocation against the reference.
Store indexed digests of random tokens, codes and session IDs. Redact secrets
from requests, redirects, traces and logs.

### Public application registration

On the loopback server, `POST /api/v1/apps` accepts JSON or URL-encoded
forms up to 16 KiB. Supply a nonblank `client_name` (up to 256 bytes)
and 1–16 exact `redirect_uris` as a JSON array, repeated form
`redirect_uris[]` fields or one newline-separated string. Each URI is
limited to 2048 bytes. Use HTTPS, HTTP on literal `127.0.0.1` or `[::1]`,
a reverse-domain scheme such as `org.example.app:/callback`, or the OOB
value above. Fragments and user information are rejected. The optional
`website` accepts HTTP or HTTPS.

The initial space-separated scope list accepts `read` (the default),
`write`, `follow`, `push` and `profile`. Registration records requested
scopes without granting access. The server admits ten validated attempts
per rolling minute across the process, including failed database attempts.
The limit resets on restart. The creation response alone includes the
generated secret and carries `Cache-Control: no-store`.

## PKCE requirement

**Decision.** Require Proof Key for Code Exchange (PKCE) with `S256` for
every authorization code issued to a public client. Treat unclassified
clients as public. A [secret shipped in a native app](https://www.rfc-editor.org/rfc/rfc8252.html#section-8.5)
does not establish confidentiality. Apply the same rule to every callback
type, including the out-of-band display flow.

[RFC 9700](https://www.rfc-editor.org/rfc/rfc9700.html#section-2.1.1) requires
public clients to use PKCE. Mastodon's [authorization endpoint](https://docs.joinmastodon.org/methods/oauth/#authorize)
accepts requests without it. Fedis [prioritizes security](README.md#design-principles)
and rejects those requests from public clients, including older apps.

Advertise only `S256` in `code_challenge_methods_supported`. Bind the
challenge and method to the authorization code. Whenever any client uses
PKCE, enforce that binding at exchange. The separate [`client_credentials`
grant](https://www.rfc-editor.org/rfc/rfc6749.html#section-4.4) is for confidential
clients and conveys no user authority.

### Confidential client enrollment

**M2 decision.** Only the instance operator may enroll or withdraw a
specific local registration. For tests, the operator controls both the
disposable instance and the synthetic server app. Keep every registration
public until explicitly enrolled. Neither registration nor token requests
can change that status. Enrollment permits the app to request its own
token within registered scopes. It grants no additional scopes or user
access and changes no PKCE binding.

Use a local PostgreSQL login with the
[`fedis_operator` role](operations.md#releases-and-shutdown).
Call `SELECT fedis.enroll_client('verified-client-id')` or
`SELECT fedis.withdraw_client('verified-client-id')` with the exact ID.
Unknown IDs raise `no_data_found`. Repeating the current state does nothing.
Each change locks the application row and records the database login,
client ID, action and time in `fedis.client_enrollment_history` in the
same transaction. Supply no credentials to these functions.
Runtime can read the application state but cannot change enrollment.

Withdrawal increments `fedis.oauth_applications.grant_generation`.
For `POST /oauth/token`, submit a URL-encoded form up to 16 KiB with
`grant_type=client_credentials`. Use HTTP Basic or include both `client_id`
and `client_secret` in the form. The space-separated `scope` defaults to
`read` and every requested scope must be registered. A successful response
includes a fresh bearer, the granted scope and the creation time in Unix
seconds. There is no user binding or refresh token.

`fedis.issue_app_token` locks the application row against withdrawal and
checks enrollment and scopes before inserting the SHA-256 digest of the
random bearer, application ID, current generation, scopes and timestamp
in `fedis.app_tokens`. Verification rejects tokens for public
clients or a mismatched generation, even after re-enrollment.

To revoke one app grant, send the bearer as the `token` field to
`POST /oauth/revoke` with the same form limit and client authentication
options. After checking the secret, `fedis.revoke_app_token` deletes only
the row matching both the client and the bearer digest. An authenticated
request returns `200` and `{}` even for an unknown, previously revoked or
foreign token so callers cannot distinguish those cases.

**Test walkthrough**

1. **Native app.** A phone app claims to be confidential and presents
   the secret bundled with every copy. It stays public. Deny
   `client_credentials` and require S256 for authorization codes.
2. **Unknown deployment.** A registration lists the same website and
   callback as a trusted service and supplies its own valid secret.
   The operator cannot verify who received it. Leave that ID public and
   deny the app grant.
3. **Controlled server.** Run the server fixture over loopback. Have it
   register a fresh app with `read` and retain the returned secret only
   on the server. Verify the client ID directly from that run and check
   that the secret never reaches a browser, distributed build or log.
   Confirm the app grant fails before enrollment. As operator, call
   `enroll_client` with that ID and commit. Retry with the same credentials
   and expect a `read` app token. The other registrations stay public.

**Withdrawal.** If control ends or disclosure is suspected, call
`withdraw_client` for that ID. Serialize withdrawal with app token issuance
for the client. In one transaction restore public status and revoke all
its app tokens. After commit, check from another process that the old
bearer fails verification and the same credentials cannot obtain a new
app token. Never revive revoked tokens. If the secret may have escaped,
use a fresh registration for any future enrollment.

**Compatibility.** [C02](compatibility.md#first-compatibility-matrix)
on Mastodon v5.0.4 proceeds directly from registration to an app grant.
Record the Fedis denial for an ordinary registration as an intentional
difference when tested. Report the operator step separately before
comparing the enrolled app's verification responses. See the [Fedis C02 results](compatibility.md#c02-app-verification).

**Open product decision.** Should operators ever enroll third-party
servers? Limit M2 to operator-controlled fixtures until the project
defines what independent evidence of server control and secret custody
would suffice.

### OAuth acceptance tests

| Request | Expected Fedis behavior |
| --- | --- |
| Public or unclassified client omits the challenge or method, submits a malformed challenge or requests `plain` | Return [`invalid_request`](https://www.rfc-editor.org/rfc/rfc7636.html#section-4.4.1) before issuing a code. Never redirect to an unvalidated callback. |
| Bound code, missing verifier | Return [`invalid_request`](https://www.rfc-editor.org/rfc/rfc6749.html#section-5.2). Issue no token. |
| Bound code, incorrect verifier | Return [`invalid_grant`](https://www.rfc-editor.org/rfc/rfc7636.html#section-4.6). Issue no token. |
| Verifier submitted for a code with no challenge | Reject the exchange for every client type. |
| Valid S256 exchange with the approved client, callback and membership | Issue one token with the approved scopes. Reject code reuse. |

### Client compatibility

| Client source inspected | Consequence of requiring PKCE |
| --- | --- |
| [Mastodon for Android](https://github.com/mastodon/mastodon-android/blob/4f503d66bb5a67cd34895325ca41b5e5c6eb03dd/mastodon/src/main/java/org/joinmastodon/android/api/session/AccountSessionManager.java#L281-L291) | Sends S256 when the [advertised Mastodon API version is at least 3](https://github.com/mastodon/mastodon-android/blob/4f503d66bb5a67cd34895325ca41b5e5c6eb03dd/mastodon/src/main/java/org/joinmastodon/android/model/Instance.java#L84-L106). Test below and above this boundary. Advertise only verified capabilities. |
| [Mastodon for iOS](https://github.com/mastodon/mastodon-ios/blob/6891b7dfeced1dfca5161ed918dd48210a059dc4/MastodonSDK/Sources/MastodonSDK/API/Mastodon+API+OAuth.swift#L160-L239) | The inspected authorization request omits PKCE. Fedis will reject it before issuing a code. |

These are source snapshots. Verify the behavior with released apps and
record the versions tested. Recheck affected clients when they add PKCE.

## Exchanging a code while permissions change

1. Validate client, callback, code expiry and PKCE. Use a short transaction
   on the primary. Take a [shared lock](https://www.postgresql.org/docs/19/explicit-locking.html#LOCKING-ROWS)
   on the membership, then lock the code and recheck all mutable conditions.
   Consume the code and issue the token together. Return it after commit.
2. Reject [reuse of a verified code](https://www.rfc-editor.org/rfc/rfc6749.html#section-4.1.2).
   Commit the revocation of any token issued from that code before returning
   the error. A failed client or verifier check cannot revoke another grant.
3. A [role or permission change](accounts.md#ownership-and-access-changes)
   locks the membership exclusively before invalidating codes and tokens.
   If exchange wins, the change revokes the token. If the change wins,
   exchange sees an invalid code. Record stream closure and push cleanup
   in the same transaction.

For every API call, check the token, client, current login, membership,
account state, [OAuth scopes](https://docs.joinmastodon.org/api/oauth-scopes/)
and resource permissions as applicable. Use one indexed lookup for the
authorization context. Recheck mutable rights in the write transaction.
Apply the same rules to [live streams](streaming.md#authorization-and-slow-readers).

## Verification

Run `bash docs/experiments/authorization.sh` with Docker. The [PostgreSQL
probe](experiments/authorization.sh) uses synthetic IDs after client verification.
In three runs, each with 500 exchanges competing with role changes, no old
token remained valid. Two unrelated authorizations survived. A rolled-back
exchange left its code usable. Eight retries of that code produced one token,
then seven reuse errors and a revoked token.

The probe covers transaction ordering. Next, compare real app registrations,
PKCE, redirects, approval and denial, token reuse and error responses with
Mastodon v5.0.4. Exercise passkey login, recovery, simultaneous browser tabs,
stream closure and push removal across processes. Measure password verification
under load before setting concurrency limits for small and large hosts.
