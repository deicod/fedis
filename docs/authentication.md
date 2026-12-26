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
| [Browser grant](#m11-03-browser-grants) | User and one browser | 30 days after last use, 400 days in total, sign-out or revocation |
| Client bearer | Browser grant and membership | One hour |
| App token | Client and approved app scopes | Until revoked, with no acting user or profile |

## Signing in and recovering access

**M3 decision for isolated tests.** Provision each synthetic login locally.
Keep public signup closed. App registration creates no user. Use the
[team role defaults](accounts.md#role-defaults) only after authentication.
The [passkey and team endpoints](#m3-08-passkeys) implement part of this table.
Password [staging and verification](#m3-09-passwords) support
[authenticator apps](#m3-10-authenticator-apps) and
[security keys](#m3-10a-security-keys). [Recovery proofs](#m3-11-recovery-proofs)
permit [passkey replacement](#m3-17-account-recovery).

| Transition | Required proof | Result and invalidation |
| --- | --- | --- |
| Provision | Local `fedis_operator` database login | Atomically create a pending user with unique email, profile and owner membership. Record the operator and time. No usable rights or grants. |
| [Public signup](administration.md#public-signup) | Opt-in instance, anonymous browser session, emailed confirmation and verified discoverable passkey | Create the user and owner membership only on successful registration. Consume the proof and require a separate sign-in. |
| First enrollment | Operator handoff secret plus confirmation from the provisioned mailbox, then registration of a user-verified passkey | Bind both proofs to that pending user and one protected browser interaction. Activate and consume both atomically with registration. End the interaction and require a new login. |
| Normal login | Passkey with user verification, or email and password followed by registered TOTP or security key | Rotate into an authenticated session with live membership rights. Password alone creates only a pending challenge. Consume pending state on completion. |
| Add a method | Repeat a complete login in this session within five minutes of the change | Rotate on reauthentication. Enable a password only with a confirmed second factor. Verify possession of each new factor. Keep other sessions and grants. |
| [Remove a method](#m13-02-access) | Repeat a complete login in this session within five minutes of the change | Refuse to remove the last complete way to sign in. The last second factor takes the password with it. Cancel logins that wait for a removed factor. Keep sessions and grants. |
| Session ends | CSRF-protected logout, 30 minutes idle or 12 hours from login, whichever comes first | Drop that session and its pending interactions only. Logout also ends this browser's [grant](#m11-03-browser-grants). Activity extends only the idle deadline. Rotation cannot extend the absolute deadline. |
| Lost factor | Use another complete login method to sign in normally. To replace lost credentials require both a verified mailbox link and an unused offline recovery code. | Either recovery proof alone grants nothing. Both permit only enrollment of a replacement verified passkey. Apply the reset below. Without both, deny reset. |
| Disable login | Audited local operator action | Block all memberships immediately, even for a sole owner. Cancel pending invitations to and from this user, bootstrap and recovery proofs, sessions, pending interactions, authorization codes and user grants across profiles. Deny login and recovery. |

Use `FEDIS_DOMAIN=fedis.test` with local loopback resolution, a loopback
TLS proxy on port 443 and a certificate trusted by the disposable browser.
Forward only the expected host to the loopback server. Pin the origin to
`https://fedis.test` and WebAuthn RP ID to `fedis.test` from configuration.
Ignore forwarding headers. Keep browser traffic inside the isolated test
environment. Deliver synthetic mail only to a private per-test memory sink
with no outbound transport or public reader. Never log proofs or link URLs.

Hand the operator secret directly to the intended tester outside email.
Use independent random, single-use, digest-backed proofs. Expire bootstrap
secrets, confirmation and recovery links after 15 minutes. Reissue voids
the previous proof and its pending interactions. Only a pending user can
repeat bootstrap. Bind proof presentation to protected POSTs, never consume
on GET. Limit pending challenges and recovery interactions to five minutes
and never outlive a constituent proof. Rate-limit issuance and attempts by
source and login. Return generic failures.

After fresh authentication, display ten random recovery codes once for offline
storage. Regeneration supersedes the set. Reserve both recovery proofs for
one interaction atomically on redemption. Never release redeemed proofs for
reuse. Commit replacement only after verified registration. In one transaction
remove all prior factors including the password, invalidate all sessions,
pending interactions, recovery material, OAuth codes and user grants for this
login, and enqueue a local notification. Require a new login and new codes.
Failure before commit leaves existing access unchanged. Serialize these
changes with issuance and recheck active status at use and commit across
processes. Membership records and unrelated users' grants survive.

**Walkthroughs**

- **Owner.** The operator provisions Alex with dormant ownership. Handoff
  and email confirmation permit only enrollment. Passkey registration
  burns both proofs. A verified assertion starts a new owner session.
  Fresh reauthentication rotates it and permits issuing recovery codes
  and inviting Jo. No app acts until separate consent and exchange.
- **Member.** Jo signs in with a verified passkey and accepts Alex's
  still-valid editor invitation. Acceptance consumes it and permits public
  posting, with no access to direct messages. After losing a TOTP device,
  password alone gives no rights. Mail plus a saved code consumes both
  proofs but grants no profile access. Replacement registration cancels
  Jo's prior access as above. New passkey login restores editor rights.
  Alex's grants survive.
- **Disabled user.** The operator disables Alex. All Alex's access ends
  as above. An existing bearer, fresh assertion or recovery attempt now
  fails. Jo retains editor rights and cannot assume ownership.

**Deferred.** No password-only enrollment, standalone password reset,
mail-only recovery, recovery address changes, staff bypass or public
account creation in M3. Identity checks for users without
recovery proofs, reactivation and succession for a locked sole owner remain
open product decisions.

### Implementation constraints

- **Prefer passkeys.** Allow multiple passkeys per user. Use a maintained
  [WebAuthn implementation](https://www.w3.org/TR/webauthn-2/#sctn-verifying-assertion)
  with user verification required for passwordless login. Verify the configured
  login origin, relying party ID and a fresh, session-bound challenge. Consume
  it once. Store the credential ID and public key with the user.
- **Passwords.** Support email and password. Follow [NIST password guidance](https://pages.nist.gov/800-63-4/sp800-63b.html)
  for length and compromised-password checks. Accept 15–128 Unicode code
  points after NFC normalization, including spaces, without truncation or
  composition rules. Reject common and compromised values via a local blocklist. Use [Argon2id](https://cheatsheetseries.owasp.org/cheatsheets/Password_Storage_Cheat_Sheet.html)
  with at least 19 MiB, two iterations, one lane, a unique salt and stored parameters. Rate-limit by login and source
  before expensive work. Use generic failures and bound [blocking work](https://docs.rs/tokio/latest/tokio/task/fn.spawn_blocking.html)
  by both memory and CPU. Release database connections during hashing.
- **Second factor.** In M3, password login also requires a registered
  security key or an authenticator app. Encrypt TOTP seeds with a key stored
  outside PostgreSQL. [Accept a time step once](https://www.rfc-editor.org/rfc/rfc6238.html#section-5.2)
  using a conditional database update. A verified passkey can complete login
  on its own. A touch-only security key is a second factor.
- **Recovery.** Encourage a second passkey. Issue [single-use recovery codes](https://cheatsheetseries.owasp.org/cheatsheets/Multifactor_Authentication_Cheat_Sheet.html)
  and store only their hashes. Require a verified
  recovery email plus an unused code to replace a lost last factor. A
  [password reset](https://cheatsheetseries.owasp.org/cheatsheets/Forgot_Password_Cheat_Sheet.html)
  alone keeps MFA enabled. After account recovery, revoke the user's sessions,
  grants and pending codes across all profiles, invalidate old recovery links
  and codes, and notify the user. Team owners cannot reset a member's login.

Use an opaque [session cookie](https://cheatsheetseries.owasp.org/cheatsheets/Session_Management_Cheat_Sheet.html)
with a `__Host-` prefix, `Secure`, `HttpOnly`, `SameSite=Lax` and `Path=/`.
Protect state-changing forms against CSRF, including approval and denial.
Rotate the session ID after login or elevation. Require fresh authentication
for changes to factors or team access. Signing out of
one browser ends that session. [Access](#m13-02-access) has separate controls
for connected apps and for revoking all of them.

### M3-07 session interface

`GET /session` starts an anonymous session or checks an existing cookie and
renders the `POST /logout` form. New sessions share a limit of ten per minute
per process, separate from app registration. PostgreSQL stores only the
identifier digest. Logout requires the configured HTTPS origin and a form
token derived separately from the opaque cookie. Disabling a user removes
their sessions. Expired rows are rejected on use and swept in small batches
on creation.

After verifying a complete login, call `session::authenticate` in the
transaction consuming the challenge. Send the rotated cookie after commit.
Use `session::current` within the protected transaction to check the user
and freshness.

Run `cargo test --locked --test session -- --ignored` with local Docker,
PostgreSQL 19 image, Python 3 and OpenSSL. Two independent test cookie jars
trust a disposable certificate for `https://fedis.test`. The test maps that
origin's port 443 to a private ephemeral loopback TLS listener.

### M11-03 browser grants

The [web client](web-client.md#signing-in) keeps its bearer in memory.
`POST /browser` hands out the next one after a reload. Send JSON with one
`action` from the instance's own origin. Unknown fields are refused.

| Action | Success | Otherwise |
| --- | --- | --- |
| `remember` with the session cookie and `X-CSRF-Token` | 204 and the `__Host-fedis-web` cookie. Ends the grant this browser held before. | 403 without a completed login |
| `open` with an optional `membership` ID | 200 as below | 204 for a visitor without the cookie, 403 and a cleared cookie once the grant has ended, 404 for a profile out of reach |
| `forget` | 204 and both cookies cleared, even if nothing was left | |

`open` returns `profiles` with `membership`, `account`, `role` and the
effective `permissions` of each profile the person can act for. The acting
profile comes first, then the others by ID, 100 at most. With a `membership`
or a single profile the answer also holds `access_token`, `token_type`,
`scope`, `expires_in`, `membership` and the credential `account`. Without
`access_token` the person has to choose or has no profile left. The scopes
are always `read write follow push`.

[Migration 0131](../migrations/0131_browser_grants.sql) stores digests only.
One person keeps 32 browsers and one grant 32 live bearers. The browser
unused for longest and the oldest bearer make room. `POST /logout`, login
disablement and [account recovery](#m3-17-account-recovery) also end the
grant. A lost membership, changed rights and a suspension end the bearers
for that profile and keep the grant.

Tokens live in `fedis.issued_tokens`. Everything reads them through the view
`fedis.user_tokens`, which hides expired rows, or through `fedis.verify_token`.
API requests, streams and the push subscriptions of apps thus share one deadline.
A [subscription of a browser](notifications.md#web-push) belongs to the grant instead. A request that
passed its last check before the deadline may finish. Streams close within
about a second. Only bearers of application 0 expire. A constraint keeps the
tokens of other clients free of a deadline.

`tests/browser.rs` covers the interface, the limits, expiry for each kind of
reader and the races with every revocation in both orders.

### M14-01 staff bearers

`{"action":"elevate","membership":"1"}` at `POST /browser` asks for the bearer of
the [staff workspace](staff-workspace.md#getting-in). Send the session cookie,
the configured origin and `X-CSRF-Token`, as for `remember`. The browser grant
plays no part. `membership` names the profile the page acts for.

The answer has status 200 with `access_token`, `token_type`, `scope`, `expires_in` and
`membership`. The scopes are always `admin:read admin:write`. Reading and writing as
a member stays with the bearer from `open`. Everything else gets 403 and
issues nothing:

- no login, one without its form token or one older than five minutes
- a login from before the [appointment](moderation.md#who-can-act)
- any profile but the one designated in the appointment, even as its owner

`fedis.elevate_browser` in [migration 0162](../migrations/0162_staff_bearers.sql)
calls `use_session` and `staff_session` like the consent to admin scopes. The
bearer lasts 30 minutes, or as long as the login if that ends sooner.
It cannot be extended. A fresh login gets another one, and 32 fit into one login.

| End | Reaches the staff bearer |
| --- | --- |
| Signing out, [ending the browser](#m13-02-access), recovery or disablement | At once, through the deleted session |
| Withdrawing or replacing the appointment | At once. Bearers from `open` go on. |
| A lost membership or a suspended profile | At once, with all bearers of that profile |
| Signing in again in the same browser | No. It is the same session. |

A withdrawal that meets a running request waits until it is complete. Otherwise the
request waits and gets nothing. The constraint `token_origin` ties client
scopes to a grant and admin scopes to a session, so that neither bearer can turn
into the other although application 0 holds both kinds of scopes.
`tests/browser/staff.rs` covers this section.

### M13-02 access

`POST /access` answers how a person can sign in, where they are signed in and
which apps have access. Send JSON with one `action`, the session cookie, the
configured origin and `X-CSRF-Token`, as for [passkeys](#m3-08-passkeys).
`list` needs a signed-in session. Everything else needs a complete login
within the last five minutes.

| Action | Effect |
| --- | --- |
| `list` | 200 with the lists below |
| `name_key` with `key` and `name` | Names a passkey or security key. At most 50 characters. An empty name removes it. |
| `remove_key` with `key` | Removes a passkey or security key |
| `remove_authenticator` | Removes the authenticator app |
| `remove_password` | Removes the password, a staged password, the authenticator app and all security keys |
| `end_browser` with `browser` | Ends one other browser with its session, grant and bearers |
| `end_browsers` | Ends all other browsers |
| `revoke_app` with `app` and `membership` | Ends all tokens and codes of one app in one profile |
| `revoke_apps` | Ends those of every app in every profile |

Changes answer 204. A missing login, a login older than five minutes and a
malformed request get 403. An item that is gone or belongs to somebody else
gets 404, an unusable name 422. If the browser's [grant](#m11-03-browser-grants) belongs to
somebody else than the login, for example after that person has approved an app there,
`list` ends the login and answers 403. A 409 refuses to remove the last complete way
to sign in or to end the browser that asks. It leaves by
[signing out](#m11-03-browser-grants).

| Field of `list` | Content |
| --- | --- |
| `email` | The address of this person, which [adding a passkey](#m3-08-passkeys) asks for |
| `confirmed` | Null once the last login no longer permits changes. Until then `seconds` tells how long it still does and `passkey` whether it used one. |
| `browsers` | `id`, `name`, `used_at` and `current`. The asking browser comes first. |
| `passkeys`, `security_keys` | `id`, `name` and `created_at`, which is null for keys from before migration 0158 |
| `password`, `authenticator` | Whether each is active |
| `recovery_codes` | Number of unused codes |
| `apps` | `app`, `membership`, `name`, `username`, `scopes` and `used_at`, 500 at most with the most recently used first |
| `more_apps` | Whether there are more |

- A complete way to sign in is a passkey, or the password with an authenticator
  app or a security key. Removing the last second factor removes the password,
  since neither works alone.
- A login and a removal wait for each other. A login that finishes first stays
  signed in and appears under `browsers`. A login that finishes later fails.
  Removing a key therefore ends no browser. End those separately.
- `browsers` joins a [session](#m3-07-session-interface) with the grant its
  browser got from `remember`. `list` joins a login that was repeated after the
  session had expired. A session from an older page such as `/enroll`
  has an entry of its own.
- An app stands for one application in one profile. Several sign-ins of
  the same app there share an entry with all their scopes and end together.
- The name of a browser holds product and system, such as `Firefox (Linux)`,
  or is null. Fedis stores neither the `User-Agent` header nor a network address.
- `used_at` is exact to the hour. Browsers derive it from their deadlines.
  Each server process writes the use of an app at most once an hour. An open stream
  counts as use. An app unused since migration 0158 has null.

[Migration 0158](../migrations/0158_access.sql) holds the rules and
[migration 0159](../migrations/0159_confirm_login.sql) those about repeating a login.
`tests/browser/access.rs` removes the credentials in every order and covers the
races, stale logins, items of others and what an end reaches.
`tests/session/access.rs` signs in with software keys.

### M3-08 passkeys

Use `serve_with_mail` with a private `LocalMail` per isolated test. Only
the harness can call `take(email)`. The ordinary server has no mailbox
reader. It uses [encrypted queued SMTP](administration.md#mail-delivery) when
configured. Provision the [pending owner](accounts.md#provisioning-synthetic-profiles)
through the operator. To replace a lost or expired handoff call
`database::accounts::reissue` with the operator connection and pending user ID.

For `POST /passkeys` send JSON up to 32 KiB with `Content-Type: application/json`,
the configured HTTPS Origin, the session cookie and `X-CSRF-Token` set to the
form value from `GET /session`. Use a JSON `action` field.

1. In an anonymous session send `mail` with `email` and `handoff`. The response
   is empty even for unknown accounts. Collect the confirmation from the
   synthetic mailbox. Each proof lasts 15 minutes. Replacing either cancels
   pending enrollment. Replacing the handoff also cancels the confirmation.
2. Send `register` with the same fields and `confirmation` from that mailbox.
   This reserves the confirmation for a single ceremony. Request a new
   confirmation after a failed or cancelled registration.
   Use the returned `publicKey` options for WebAuthn creation. Send `finish`
   with the JSON `credential` from the authenticator. Verified registration
   activates the user, consumes both proofs and ends the session atomically.
3. Start another session and send `login` without identifying the user.
   Use the returned `publicKey` options for a discoverable assertion, then
   send `finish` with `credential`. Success rotates the cookie. Fetch a new
   form token after rotation. Repeat in a signed-in session to refresh
   authentication for that same user.
4. To add a key, send `register` with only the signed-in user's `email`,
   then `finish`. Both steps require authentication within five minutes.
   Each user can store up to ten credentials.

[Migration 0013](../migrations/0013_passkeys.sql) keeps the
[webauthn-rs](https://docs.rs/webauthn-rs/0.6.3/webauthn_rs/struct.Webauthn.html)
state server-side. One ceremony per cookie lasts at most five minutes.
Starting another replaces it. Even a failed credential verification consumes
the challenge. The configured host determines both HTTPS origin and RP ID.
The local service admits 100 mail attempts, 100 starts and 100 identifiable
assertions per rolling minute per process across the loopback source.
Each category also admits at most ten attempts per supplied login or
authenticator handle. Anonymous assertion starts have no login to limit.

`tests/session/passkey.rs` exercises both HTTPS cookie jars with a software
authenticator. The test adapter supplies resident credential discovery.
The [release drill](administration.md#release-drill) adds Chromium and
isolated SMTP. Physical authenticators and public relays remain untested.

### M3-09 passwords

Use protected JSON `POST /password` with the session cookie, origin and CSRF
header used for passkeys. The `stage` action takes `password` and returns
204 only after checking fresh passkey authentication before and after the
hash. A password that is too short, too long or common gets 422. It writes
only `staged_password`. Authenticator app or security key
confirmation promotes it. [Removing](#m13-02-access) the last second factor
clears the active hash.

`verify` takes `email` and `password`. Incorrect,
disabled, staged-only and missing credentials return 403. A match against
`active_password` returns 202 and sets only `pending_user` and `pending_until`
on that session for at most five minutes. A signed-in session accepts only the
own credentials. This repeats a login for people without a passkey. It stays as
old as it was until the second factor completes it. Check both fields and
session validity under lock at second-factor completion. Rotation clears
the proof, as do changes to user state, email or the active hash.

The isolated server uses the local `passwords` common-password list plus
a few well-known examples. This static list has no live breach feed.
Only the Argon2id profile above with a 16-byte salt is accepted. Two
blocking jobs per server reserve at most 38 MiB of Argon2 work memory
in total. Saturation returns 503. Each server admits 30 attempts per
socket peer IP and eight per lowercased login per fixed minute window
(429 on exhaustion). All clients behind the loopback proxy share its IP.
Measure and revisit these local limits before scaling out.

### M3-10 authenticator apps

Set `FEDIS_TOTP_KEY` to 32 random bytes encoded as 64 hex digits. Keep
the same private key outside PostgreSQL across restarts and processes.
Missing or malformed configuration disables only `POST /totp` (503).
The server encrypts each seed with XChaCha20-Poly1305, a random nonce
and the user ID as associated data. There is no key rotation tool yet.

Use the same protected JSON requests as for passwords.

1. After staging a password, send `{"action":"enroll"}` to `/totp`.
   Enter the returned Base32 `secret` in the authenticator using SHA-1,
   six digits and a 30-second period. `qr` holds the rows of a QR code with the
   same secret, `1` for a dark module. Restarting replaces the staged seed.
2. Send `{"action":"confirm","code":"…"}` with the six-digit string.
   Both steps require the same fresh passkey session as staging. Confirmation
   activates the password and seed together, replacing any previous pair.
   It consumes this period and clears pending password challenges. A wrong
   code gets 422, a login that is too old 403.
3. After password verification returns 202, send
   `{"action":"complete","code":"…"}` with a new code. Only the current
   PostgreSQL time step is valid. Success returns 204 and rotates the cookie.
   A failed code leaves the challenge pending until its original deadline.

The endpoint allows 30 requests per peer IP and eight per identified user
per fixed minute on each server. Synchronize clocks before testing.

### M3-10a security keys

Use protected JSON `POST /passkeys` with the same origin, CSRF header,
cookie, rate limits and single-use challenges as [passkeys](#m3-08-passkeys).

1. Stage a password after fresh passkey authentication. In the same session
   send `{"action":"register_key"}`. Use the options for WebAuthn creation.
2. Send `finish` with the registration credential. The response contains
   assertion options. Obtain a signature from the new key and send `finish`
   again with that assertion. Only this second step activates the staged
   password and adds the key. It preserves any active TOTP seed and other
   keys. Restaging cancels pending key enrollment.
3. After password verification returns 202, send `{"action":"use_key"}`.
   Obtain an assertion with one of the returned credentials and send
   `finish`. Success returns 204 and rotates the cookie. Verifying the
   password again invalidates any outstanding assertion challenge.

Security keys share the ten-credential cap and unique ID namespace with
passkeys. WebAuthn requests preferred user verification for these keys.
A touch can suffice after password verification. Even a verified assertion
from a credential registered this way cannot sign in by itself. Tests use
a software authenticator. Physical keys remain untested. The options ask for no
credential protection. Chromium refuses to protect a key by a verification
that is only preferred.

### M3-11 recovery proofs

Send JSON to `POST /recovery` with the same origin, session and CSRF headers
as `/passkeys`. The body limit is 1 KiB. Each action allows ten attempts per
login and 100 across the loopback proxy per minute per server process.

1. With a fresh complete login send `{"action":"codes"}`. Save the ten values
   in the returned `codes` array offline. Each request replaces the set and
   cancels outstanding recovery links and interactions.
2. In a signed-out browser send `{"action":"link","email":"jo@fedis.test"}`.
   A 204 discloses nothing about enrollment. For an active login with codes
   remaining, the harness receives the 15-minute link token via
   `LocalMail::take`. Reissue cancels any earlier link and interaction.
3. In a signed-out browser send `action` set to `redeem` with `email`,
   the mailbox token in `link` and one offline `code`. A 204 burns both
   proofs and rotates the cookie. The browser remains signed out.
   The restricted interaction lasts at most five minutes and ends on link
   or session expiry, logout, rotation, disablement or reissue.

Redemption leaves credentials and existing authenticated sessions unchanged.

### M3-17 account recovery

The web client leads through all steps at [`/recover`](web-client.md#recovering-access).
After redemption use the rotated cookie and a new CSRF token for
[`POST /passkeys`](#m3-08-passkeys). Complete both challenges within the
original recovery deadline.

1. Send `{"action":"replace"}` in the same browser. The reservation selects
   the login. Register a discoverable, user-verified passkey using the returned
   `publicKey` options. A new user handle avoids overwriting an existing
   resident credential if recovery fails.
2. Send `finish` with the registration `credential`. The response contains a
   discoverable assertion challenge. Select the new passkey and send
   `finish` with the signed assertion. Both the handle and key must match.
3. A 204 ends the recovery session. Start a new session, sign in with the
   replacement passkey and generate new offline codes. Existing memberships
   remain in place.

[Migration 0023](../migrations/0023_replace_passkey.sql) checks
`fedis.recovery_context` under the login lock and commits replacement,
revocation across profiles and a pending notice together. A failed
verification consumes the challenge. A still-valid reservation can restart
with `replace`. After commit the harness receives the notice via
`LocalMail::take`. The pending flag is acknowledged against the new handle.
The local test service has no background retry. In production the
[mail job](jobs.md#mail-delivery) takes over the notice inside the replacement transaction.

## Mastodon 5 client contract

The backend needs a small browser flow for login, profile selection and
consent. The app directs the user there and receives an authorization code.

| Request | Behavior to preserve |
| --- | --- |
| `GET /.well-known/oauth-authorization-server` | Publish verified [metadata](https://docs.joinmastodon.org/methods/oauth/#authorization-server-metadata), including `app_registration_endpoint`, scopes, S256 and supported prompts. |
| `POST /api/v1/apps` | Register [one or more callbacks](https://docs.joinmastodon.org/methods/apps/#create). Accept both newline-separated and array forms. Return the client secret on creation. |
| `GET /api/v1/apps/verify_credentials` | Accept [app and user tokens](https://docs.joinmastodon.org/methods/apps/#verify_credentials). Return app details without the secret. |
| `GET /oauth/authorize` | Honor login and forced reauthentication. Accept creation only with public signup and S256. Reject invitations. Reference [`prompt=login`, `prompt=create`, invitations and `force_login`](https://docs.joinmastodon.org/methods/oauth/#authorize). Return the caller's `state` on approval or denial. |
| `POST /oauth/token` | Support [`authorization_code` and `client_credentials`](https://docs.joinmastodon.org/methods/oauth/#token) with [Basic or form authentication](https://github.com/mastodon/mastodon/blob/v5.0.4/app/presenters/oauth_metadata_presenter.rb#L64-L74). Preserve the code's approved scopes even if the request supplies others. |
| `GET /api/v1/accounts/verify_credentials` | Return the selected profile, subject to [the endpoint's scopes and account state](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/api/v1/accounts/credentials_controller.rb#L3-L13). |
| `GET` or `POST /oauth/userinfo` | Require `profile`. Return the [account's actor URI as `sub`](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/oauth_userinfo_serializer.rb#L6-L14). Keep the login and team roster private. |
| `POST /oauth/revoke` | Check the calling client, revoke its token and remove [associated push access](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/oauth/tokens_controller.rb#L6-L16). Match [revocation responses](https://docs.joinmastodon.org/methods/oauth/#revoke) for repeated requests. |

Beyond M3, test [deprecated account creation](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/api/v1/accounts_controller.rb#L11-L27)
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

### Browser client CORS

Set `FEDIS_ELK_ORIGIN` to one serialized HTTPS origin, for example
`https://elk.example.org:8443`. Omit the default port and trailing slash.
An invalid value prevents startup. Leave it unset to disable CORS.

The policy covers `/api/v1/` and `/api/v2/` except their `admin/` subtrees,
`/.well-known/oauth-authorization-server`, `/oauth/token`, `/oauth/revoke`,
`/oauth/userinfo` and `/nodeinfo/2.0`. Elk can read the 404 from its optional
NodeInfo probe. Keep session, login, consent and operator handlers
outside these client routes. Use explicit bearer headers and omit cookie
credentials. Fedis never grants credentialed CORS. Session origin and CSRF
checks still apply. The planned [web client](web-client.md#signing-in)
shares the instance's origin and needs no CORS.

Axum handles `OPTIONS` without executing the requested method. A matching
origin can preflight GET, POST, PUT, PATCH or DELETE only when the route
advertises that method. Allowed request headers are `Authorization`,
`Content-Type` and `Idempotency-Key`. Actual responses including errors
expose `Link` to that origin. Preserve all `Vary` headers through the proxy.
Other origins receive no grant. CORS controls browser access to responses
and does not replace authorization or prevent simple requests reaching Fedis.

### Authorization server discovery

Both discovery documents require the same database and domain check as
`/ready`. The issuer matches userinfo’s `iss` (`https://one.test/` for
`one.test`). The configured domain determines every endpoint URL even
when Host and forwarding headers disagree.

Advertise code responses via query, S256, the `login` prompt and both
token grants with Basic and form authentication. Advertise `read`,
`read:accounts` and `profile` for identity and `write:follows`, `write` and
`follow` for local follow commands. Blocking accepts `write:blocks`, `write` or `follow`,
muting `write:mutes`, `write` or `follow`.
Profile edits accept `write:accounts` or `write`.
Publishing accepts `write:statuses` or `write`. Authenticated status lookup
accepts `read:statuses` or `read`. Clients can
register applications regardless of signup settings. With public signup
and mail delivery enabled, advertise the `create` prompt and set both
`registrations.enabled` and `registrations.oauth` to true. Both default to false.

### Pending authorization requests

`GET /oauth/authorize` accepts a code request with an exact registered
`redirect_uri`, a `client_id`, optional `state` and registered `scope`
(default `read`). Supply a canonical unpadded base64url SHA-256 challenge
and `code_challenge_method=S256`. Only enrolled confidential clients may
omit both. The query limit is 16 KiB. Duplicate fields, `invite_code`,
unsupported prompts and invalid requests fail locally without a redirect.

HTML browsers receive a 303 to `/oauth/consent/{handle}`. For `prompt=create`,
require S256 even for confidential clients and append `?create=1` to show
signup in a signed-out session. This view grants no access. Users who
are already signed in must authenticate again. Other clients
receive JSON containing only the opaque `interaction` handle. Callback
query parameters named `code`, `state` or `error` are rejected to prevent
ambiguous responses.
PostgreSQL links its digest to a browser session and saves the application
generation, callback, display flag, scopes, state and decoded challenge.
A session holds up to 16 live requests, each lasting five minutes. Requests
follow cookie rotation and disappear on logout.

Open `GET /oauth/consent/{handle}` in the same session. The sign-in page
uses the existing passkey ceremony and reloads the interaction after
session rotation. The consent and code pages exclude scripts. They load only
[styles and a typeface](web-design.md#pages-of-the-server) from the same origin.
For `prompt=login` or `force_login=true` (also `1`),
login must follow request creation. The selector shows the app, callback,
scopes and live profiles, 100 per page. Submit one form to the same URL
with the session CSRF proof, same-origin Origin and `decision=deny` or
`decision=approve` with the selected `membership`. The form page repeats
`strict-origin` in HTML so a proxy appending `no-referrer` cannot suppress
the POST origin. The referrer carries no interaction path. A missing or
null Origin still fails the session check.

A decision consumes the interaction. Approval rechecks enrollment and
membership, and saves only the digest of a random one-minute code with
the grant details. A 303 carries `code` or `error=access_denied` and any
caller state. The out-of-band flow displays the result locally instead.

### Authorization code exchange

Send a URL-encoded form to `POST /oauth/token` with
`grant_type=authorization_code`, the `code` and the exact `redirect_uri`.
Authenticate with HTTP Basic or form fields `client_id` and `client_secret`.
Include `code_verifier` exactly when the request used S256. Any supplied
`scope` leaves the approved scopes unchanged.

For JSON, send the same grant type, code, redirect URI, client ID and
client secret as strings in one object. Include a string `code_verifier`
for every challenged code, including Android's. Only an enrolled server
exchanging an unchallenged code can omit it. An optional string `scope`
cannot narrow or expand consent. JSON null never means omission.
JSON revocation accepts only `client_id`, `client_secret` and `token`.
Both objects reject extra or duplicate fields and a simultaneous
Authorization header. Form and JSON share the secret check and grant
transaction. Missing and incorrect proofs both return `invalid_grant` in
that transaction.

`fedis.exchange_code` consumes the code and stores a fresh bearer digest
through `fedis.user_tokens` with the membership, application generation and approved
scopes. The row retains the code digest, callback and challenge so a verified
replay can revoke just that grant even after the code's original deadline.
An invalid or reused code returns `invalid_grant`.

### Authorized identity

Send one bearer in the Authorization header. Both token kinds identify
the app at `GET /api/v1/apps/verify_credentials`. Account verification
accepts user tokens with `profile`, `read` or `read:accounts` and returns
`id`, `username`, `acct`, `uri` and `url`. Migration 105 adds
`fedis.verify_account` for the display name, escaped note, profile image
fields, creation time from the account ID and source fields. It uses
`verify_token` in the same snapshot. Image URLs are empty until available.
Migration 0129 uses the public account card for both credential reads and
profile saves. Count active followers, active accounts followed and
undeleted public posts. Pending requests and restricted posts do not
change those public totals. Keep raw source fields in credentials only.
GET and POST at `/oauth/userinfo` require `profile`
and return `iss`, `sub`, `preferred_username` and `profile`.

`PATCH /api/v1/accounts/update_credentials` accepts multipart or JSON up to
32 KiB. UTF-8 text parts include `display_name` (256 characters) and
`note` (4096 characters). `configuration.accounts` in both instance documents names
all text limits like Mastodon v5.0.4. Browsers send a line break in a form as CRLF, so
`note` keeps it as LF and counts it once. An empty name or bio clears it. Omission
preserves it. Duplicate and unsupported parts reject the whole request.
[Migration 0113](../migrations/0113_profile_text.sql) locks the grant and
membership, rechecks `write` or `write:accounts` and `edit_profile`, and
returns the updated credential account with escaped `note` and raw
`source.note`. The narrow write scope alone cannot call account verification.

Every credential account has the `role` of the reference with `id`, `name`, `color`,
`permissions`, `highlighted` and `collection_limit`. It tells what the
[staff appointment](staff-workspace.md#getting-in) of this member covers. Anybody
else gets ID `-99` with the permissions `"0"`, including colleagues
on the same profile.

[Migration 0114](../migrations/0114_profile_fields.sql) extends the same
locked update to ordered profile fields. Send both `fields_attributes[i][name]`
and `fields_attributes[i][value]` for each consecutive index starting at zero.
Up to four pairs replace the collection in index order. Each part allows
255 Unicode scalar values. Names must contain non-whitespace text except
when a single empty name and value at index zero clear the collection.
Omitting all pairs preserves it. Credentials expose editable text in
`source.fields`. The top-level `fields` on credentials and public profile
cards escape HTML in both strings. `verified_at` is always null and
cannot be submitted.

[Migration 0115](../migrations/0115_profile_settings.sql) accepts shared
`discoverable` (bio search) and `indexable` (public post search) flags as
multipart text `true` or `false`, or as JSON booleans. JSON also accepts
`locked` for approval of new follows. Credentials return `locked` and
`discoverable` on the account and `indexable` in `source`. A changed flag
requires `edit_profile`. Android can echo unchanged flags when saving
personal settings with a write grant. A denied change rejects the whole PATCH.

JSON `source` saves draft defaults for the token's membership only.
`privacy` accepts `public`, `unlisted`, `private` or `direct`. An explicit
choice survives lock changes. `language` uses the status language syntax
up to 64 bytes. JSON null clears it. `quote_policy` accepts `public` or
`nobody`. Since [migration 0157](../migrations/0157_profile_editor.sql) null forgets it, so
that the member decides about each quote again. Unsupported policies such as `followers` return 422. Null
privacy returns 400. Omitted keys, null flags and a null source preserve values. False explicitly disables a flag.

Account verification adds draft defaults to the private `source` object.
`GET /api/v1/preferences` requires a user bearer with `read` or
`read:accounts`. It returns the same values under `posting:default:*`.

| Account source | Preference | Initial value |
| --- | --- | --- |
| `privacy` | `posting:default:visibility` | `private` for locked profiles, `public` otherwise |
| `language` | `posting:default:language` | JSON `null` leaves language selection to the client |
| `quote_policy` | `posting:default:quote_policy` | JSON `null` leaves the policy unset |
| `sensitive` | `posting:default:sensitive` | `false` |
| `home_order` | `reading:home:order` | `activity` sorts by the time of the boost |

Save a personal [home feed order](timelines.md#home-feed-order) with
`PATCH /api/v1/accounts/update_credentials` and the JSON body
`{"source":{"home_order":"original"}}`. Use `"activity"` to switch back.
The choice applies across clients using that membership. Other members
of a shared account keep their own preference. Omitting the field
preserves the current value. Null and unknown values return 400.

Reading defaults keep sensitive media hidden until expanded
(`reading:expand:media` is `default`) and warnings collapsed
(`reading:expand:spoilers` is `false`). These two defaults remain fixed.
[Publishing](posts.md#publishing-in-m4) still requires
explicit visibility and checks the caller's permissions for that audience.
A denied private post never falls back to public.

The token selects the membership regardless of the browser cookie.
Both `uri` and `sub` use the original `fedis.account_ids.actor_uri`
reservation even when the current handle changes. Invalid bearers,
inactive users, suspended accounts and lost memberships yield 401.
A valid user token lacking scope yields 403. An app-only token at
either profile endpoint yields 422.

### Read-only announcements and content filters

`GET /api/v1/announcements` requires a live user token with no additional
scope restriction. `GET /api/v2/filters` also requires `read` or
`read:filters`. The latter scope grants no notification access.
[Notification policy](notifications.md#filtering-and-requests) and
filtered notification requests never populate the content filter list.

Fedis has no source of published announcements or account content filters.
Both collections return `200 []` with `Cache-Control: no-store` after
verification. Database errors return 503. Announcement dismissal and
reactions, filter creation, editing and deletion are unsupported.
Writes to the collection URLs return 405.

### Public application registration

On the loopback server, `POST /api/v1/apps` accepts JSON or URL-encoded
forms up to 16 KiB. Supply a nonblank `client_name` (up to 256 bytes)
and 1–16 exact `redirect_uris` as a JSON array, repeated form
`redirect_uris[]` fields or one newline-separated string. Each URI is
limited to 2048 bytes. Use HTTPS, HTTP on literal `127.0.0.1` or `[::1]`,
a reverse-domain scheme such as `org.example.app:/callback`, or the OOB
value above. The only private scheme with an authority accepted for
Android is the literal `org.joinmastodon.android-auth://callback`. It
requires S256 even if an operator has enrolled the client. The callback
is compared byte for byte at authorization and exchange. It does not
identify a trusted application. Fragments and user information are rejected.
The optional `website` accepts HTTP or HTTPS.

The space-separated scope list accepts `read` (the default), `read:accounts`, `read:blocks`, `read:mutes`, `read:filters`, `read:statuses`,
`write`, `write:accounts`, `write:statuses`, `write:follows`, `write:blocks`, `write:mutes`, `follow`, `push` and `profile`. Registration records requested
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

To revoke one app or user grant, send the bearer as the `token` field to
`POST /oauth/revoke` with the same form limit and client authentication
options. After checking the secret, `fedis.revoke_app_token` deletes only
the row matching both the client and the bearer digest. Other devices
with separate grants retain access. An authenticated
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

**Self-hosted Elk v1.0.1.** Use only an isolated HTTPS deployment you
operate. Before starting login, disable logging of request and response
bodies, query strings and redirect headers on both servers and their
proxies. Elk passes a bearer in a redirect. Keep the browser disposable.

1. Start login to populate [Elk's server cache](https://github.com/elk-zone/elk/blob/v1.0.1/server/utils/shared.ts#L92-L105).
   On that host, read only the `client_id` and registered callbacks from
   the private storage entry for this Fedis server and Elk origin. For
   `https://elk.test` and `one.test` the logical key is
   `servers:v4:one.test:elk-test.json`. Match the ID against the login
   request and the callback against the Fedis registration, including
   the encoded origin. A matching name, hostname or cache key alone
   cannot establish custody.
2. Check storage permissions and inspect the deployed login and callback
   handlers. Only the server should read the secret and submit it over
   HTTPS to Fedis. Verify in place that browser requests, responses,
   client bundles and logs contain no client secret. Never dump the cache
   or export a browser trace. Leave the registration public if unsure.
3. As the database operator run `SELECT fedis.enroll_client('verified-client-id')`
   with that ID, commit and restart login using the cached registration.
   After the drill or on loss of custody, run
   `SELECT fedis.withdraw_client('verified-client-id')` and commit.
   Withdraw the old ID even if Elk has evicted its entry. A replacement
   starts public and needs a fresh custody check and enrollment.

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
| Bound code, missing verifier | The shared grant check returns `invalid_grant`. Issue no token. |
| Bound code, incorrect verifier | Return [`invalid_grant`](https://www.rfc-editor.org/rfc/rfc7636.html#section-4.6). Issue no token. |
| Verifier submitted for a code with no challenge | Reject the exchange for every client type. |
| Valid S256 exchange with the approved client, callback and membership | Issue one token with the approved scopes. Reject code reuse. |

### Client compatibility

| Client source inspected | Consequence of requiring PKCE |
| --- | --- |
| [Mastodon for Android](https://github.com/mastodon/mastodon-android/blob/4f503d66bb5a67cd34895325ca41b5e5c6eb03dd/mastodon/src/main/java/org/joinmastodon/android/api/session/AccountSessionManager.java#L281-L291) | Sends S256 when the [advertised Mastodon API version is at least 3](https://github.com/mastodon/mastodon-android/blob/4f503d66bb5a67cd34895325ca41b5e5c6eb03dd/mastodon/src/main/java/org/joinmastodon/android/model/Instance.java#L84-L106). Fedis returns 3 for this client during [instance discovery](compatibility.md#c01-partial-comparison). |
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
