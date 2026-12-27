# First administrator and user management

Public signup is closed by default. An operator with a separate PostgreSQL login
creates a pending owner and explicitly appoints that user as an instance
administrator in one transaction. Neither the first HTTP request nor the
first registered profile gets special privileges.

## Prepare a Compose deployment

Build the image from this checkout with `docker build -t fedis:local .`.
Use a trusted private network to [provision PostgreSQL 19 and the Fedis
roles](operations.md#releases-and-shutdown). As database administrator,
create a dedicated login for each operator. For example, in psql run
`CREATE ROLE alex_ops LOGIN IN ROLE fedis_operator;` and
`\password alex_ops`. Keep `fedis_operator` itself NOLOGIN. Do not grant
this role to the web, worker or migration login. Do not grant runtime or
migration membership to the operator. Restrict PostgreSQL connections to
the trusted network and operator hosts.

Create three private environment files outside the checkout. Use mode 0600.
Each sets the same `FEDIS_DOMAIN=social.example` and its own `DATABASE_URL`
using the [documented URL format](../README.md#build-locally). Use
`fedis_migrator` in migrator.env, `alex_ops` in operator.env and
`fedis_runtime` in runtime.env. Add the [mail settings](#mail-delivery)
only to runtime.env. With the database already on the external network
named `fedis`, save the following as compose.yaml.

```yaml
services:
  web:
    image: fedis:local
    command: [serve]
    env_file: /etc/fedis/runtime.env
    ports: ["127.0.0.1:8080:8080"]
  worker:
    image: fedis:local
    command: [worker]
    env_file: /etc/fedis/runtime.env
    profiles: [extra-worker]
  migrate:
    image: fedis:local
    command: [migrate]
    env_file: /etc/fedis/migrator.env
    profiles: [maintenance]
  operator:
    image: fedis:local
    env_file: /etc/fedis/operator.env
    command: [admin, list]
    profiles: [maintenance]
    logging:
      driver: none
networks:
  default:
    name: fedis
    external: true
```

Terminate HTTPS at a reverse proxy for the configured domain, preserving
the Host header and forwarding to loopback. Keep request bodies, cookies,
terminal output and environment files out of logs. Run the operator
command interactively in a private terminal without session recording.

```sh
docker compose run --rm migrate
docker compose up -d web
docker compose run --rm operator admin create --username alex --email alex@example.org
```

The image entrypoint is `fedis`. Outside Compose, run
`fedis admin create --username alex --email alex@example.org` with the
operator environment. Use a unique lowercase ASCII email and a unique
username with 1–30 lowercase ASCII letters, digits or underscores.
Duplicate or invalid input rolls back the appointment and profile.

## Public signup

Set up the first administrator and [mail delivery](#mail-delivery) first.
Staff with `manage_instance` open and close registration under "Moderation" in the web client or with `registrations` in
[the instance settings](staff-workspace.md#reading-and-changing-the-settings). Fedis refuses to open it for them
as long as mail delivery is missing.
Alternatively, connect to the database as the table owner or database administrator and run

```sql
UPDATE fedis.instance SET public_signup = true WHERE singleton;
```

The change takes effect without a restart. With SMTP configured,
`GET /api/v2/instance` now returns `registrations.enabled` and
`registrations.oauth` as true. Share `https://social.example/signup` or
choose **Create account** in Mastodon for Android and enter the domain.
Use a signed-out browser with WebAuthn JSON support. Keep the same session
open, paste the emailed code within 15 minutes, choose a public username
and create a passkey. The [username rules](#prepare-a-compose-deployment)
also apply here. Reserved names include `admin`, `administrator`, `root`,
`system`, `support`, `moderator`, `staff`, `abuse` and `postmaster`.

Fedis creates an active owner account with no staff rights in the same
transaction that stores the passkey. No manual approval is needed.
Sign in with the passkey to review app access. If the five-minute OAuth
request expired, restart sign-in in the app. A completed account remains
active. Existing and operator-provisioned logins cannot be claimed here.

Staff with `manage_instance` can add or remove [blocked email domains](staff-workspace.md#email-domain-blocks)
under Sign-up in the Instance place. A block covers the domain and every subdomain. Sign-up applies
it when someone requests a code and when they activate the account. A queued code is also checked
before it goes to the relay. The same mail response covers eligible, already used and blocked addresses.
Existing accounts keep their access and operators can still provision logins at those domains.

Each server admits ten signup mail requests per minute. A mailbox has
a two-minute cooldown across browsers. A new code in the same session
replaces the old one. Switching addresses abandons the previous request.
Monitor relay usage and abuse reports. To close registration and discard
pending requests without affecting existing accounts, run

```sql
UPDATE fedis.instance SET public_signup = false WHERE singleton;
```

## Enroll and verify

1. Give the intended user the printed URL and private handoff through a
   verified channel separate from their mailbox. The handoff appears once,
   on standard output after commit. Never put it in a URL or command line.
2. Open `https://social.example/enroll` in a recent browser with WebAuthn
   JSON support. Enter the email and handoff, select **Send confirmation**
   and keep the same browser session open. The response hides eligibility.
3. Enter the latest emailed confirmation, select **Create passkey** and
   complete user verification. Each proof expires 15 minutes after issue.
   Both must still be valid at activation. A confirmation starts only one
   ceremony. If creation fails or is cancelled, request another confirmation.
   Resending invalidates the earlier confirmation and ceremony.
4. Activation ends the anonymous session. Select **Sign in with a passkey**
   and complete a fresh assertion. Enter the numeric user ID from the CLI
   and select **View latest staff appointment**. The audited read should
   show `instance_admin`. The [staff access rules](moderation.md#who-can-act)
   also govern this operation. Sign out on shared devices.

## Operator commands and recovery

Use `docker compose run --rm operator` before each command below. The
example ID is 1. Always obtain the actual user ID from the list.

| Command | Effect |
| --- | --- |
| `admin list` | Show IDs, email, state, original profile and administrator appointment. |
| `admin reissue 1` | Print a new 15-minute handoff for a pending login. Invalidate the previous handoff, confirmation, queued mail and ceremony. |
| `admin grant 1` | Appoint a pending or active user on their original, unsuspended owner membership. Refuse an existing staff appointment. |
| `admin revoke 1` | Withdraw the administrator appointment immediately, including admin OAuth codes and tokens. Ordinary access continues. |
| `admin disable 1` | Disable login across all profiles and invalidate sessions, grants and outstanding login proofs. Existing roles remain dormant. Revoke separately to remove the appointment. A login that staff have frozen can be disabled too. After that staff can't [enable](staff-workspace.md#lifting-a-restriction) it any more. |

Grant and revoke are recorded as `set_staff` and `remove_staff` with the
operator login, user, timestamp and appointment state. Replace a scoped
staff appointment only through the existing deliberate `set_staff`
procedure. No owner can use membership management to appoint staff.

**Loss of the last administrator.** Keep independent operator access
available offline. For a lost pending handoff use reissue. For an active
administrator with a lost device use [normal recovery](authentication.md#signing-in-and-recovering-access)
if both proofs are available. Otherwise revoke the old appointment and
disable a compromised login. Use `admin grant` for another verified owner
or `admin create` with a new username and verified mailbox. Complete the
same fresh sign-in and audit check. These commands do not require a live
administrator session, reset an active user's passkey or transfer ownership
of their profiles.

## Mail delivery

Set all six values below on every web and worker instance. Generate the
independent 32-byte mail key once with `openssl rand -hex 32`. Persist it
in a secret store outside PostgreSQL and restore the same value after
restarts. Use separate secrets for TOTP and actor keys. An optional
`FEDIS_SMTP_CA` points to a mounted PEM root for a private relay.

```dotenv
FEDIS_MAIL_KEY=<64 hex digits>
FEDIS_SMTP_FROM=accounts@social.example
FEDIS_SMTP_HOST=smtp.example.org
FEDIS_SMTP_PORT=465
FEDIS_SMTP_USER=<relay username>
FEDIS_SMTP_PASSWORD=<relay password>
```

Use authenticated SMTP with implicit TLS and a certificate valid for the
configured DNS hostname. Plain SMTP and STARTTLS ports are unsupported.
Partial or malformed configuration fails startup. Omitting all mail
settings leaves delivery disabled. Mail requests then fail with 503 and
credential replacement cannot commit without its notice. The in-memory
mailbox is available only through the isolated test server APIs.

Public signup, enrollment, recovery, replacement notices and appeal confirmations use
the same [durable mail queue](jobs.md#mail-delivery). Check for generic
`mail delivery deferred`, `mail delivery stopped`, `mail job failed` or
`mail cleanup failed` messages. Check relay availability, credentials,
certificate trust, sender permission, clock and the shared key. Restart
with corrected settings. Workers resume eligible mail automatically.
Drain pending mail before changing keys. Losing the key prevents decryption.
After a terminal failure, request a fresh proof if needed. A failed
replacement notice does not undo a committed credential change.

## Release drill

On Linux with Docker, PostgreSQL 19 image, OpenSSL, Chromium at
`/usr/bin/chromium`, Python and uv, run both commands against the local
release image. The test creates a disposable cluster, loopback HTTPS proxy
and authenticated TLS receiver. Chromium uses a virtual CTAP2 authenticator.
The crash drill waits for real one-minute leases to expire.

```sh
uv run --with playwright tests/admin.py fedis:local
uv run --with playwright tests/admin.py fedis:local --crash
```

## Elk browser drill

Run [M10-05](tasks/m10.md#m10-05) through [M10-13](tasks/m10.md#m10-13) on an isolated Linux test host with
the [release drill](#release-drill) tools, NSS `certutil`, socat, Git,
Node 24, pnpm 11.6.0 and the `node:24-bookworm` Docker image. Use a fresh
checkout and build outside Fedis. From the Fedis root run

```sh
elk=$(mktemp -d)
git clone --depth 1 --branch v1.0.1 https://github.com/elk-zone/elk.git "$elk"
(
  cd "$elk" &&
  test "$(git rev-parse HEAD)" = ace6a4c43a8d13c753a4bbd72a03adecbab250dc &&
  SHARP_IGNORE_GLOBAL_LIBVIPS=1 pnpm install --frozen-lockfile &&
  pnpm build
)
docker build -t fedis:m10-13 .
for run in 1 2; do
  timeout 150 uv run --with playwright==1.66.1 tests/elk.py fedis:m10-13 "$elk" || exit 1
done
```

[The fixture](../tests/elk.py) checks the source and build revision.
Chromium maps `elk.test` and `one.test` to a loopback proxy and trusts a
temporary CA in its own home directory. Elk runs with Docker networking
disabled. Unix sockets carry browser traffic to Nitro and relay Elk's
HTTPS connections to Fedis. The fixture restricts browser requests to
the two origins. It provisions Alex with a virtual passkey, seeds 45
posts and checks the [cached registration](authentication.md#confidential-client-enrollment)
against the browser request and the database, including the secret digest.
Enrollment applies only to this disposable instance. From Elk's origin,
the drill reads empty announcement and content filter arrays with the
signed-in user token. It follows two
equivalent spellings of a hashtag, checks the card on Elk's Hashtags page and verifies that
unfollowing empties the collection. It returns home, adds two
local readers with fixture tokens, publishes from the home editor and
checks the reloaded timeline, reader access, quote denials and a separate
keyed replay through the browser. It publishes a poll and checks both
choices after reload. It pastes a PNG into the editor and checks the
attachment control and media API. The web server and worker share a
private store in a fresh Docker volume. It opens the emoji picker with a cold
cache and checks that selecting 😀 inserts it into the editor. It then
creates a list through the API, checks both directions of membership
and opens Elk's Lists page to verify the title. It locks Alex's
profile, sends a follow request from Dave and checks the collection
from both accounts before Dave withdraws the request. It verifies
that Alex's collection is empty again. It compares both public
instance endpoints with registration closed and open, simulates a v2
404 on reload and checks Elk's converted instance in local storage.

The proxy forwards WebSocket upgrades to Fedis. The drill matches a
private update and favourite notification to Elk's home card and badge.
It revokes Elk's token from the server side and checks the socket closes
and account verification fails. A separate grant for Alex stays connected
and receives the next private post. Each run starts from an empty database
and browser profile.

Keep browser debugging, tracing, screenshots and access logs off. Elk
passes a code and then a bearer in redirect URLs. Never export the
profile, cache, headers or query strings. Report the failing stage,
exception type and line numbers. Normal exit or a test failure closes
the browser and relay, removes containers and deletes the temporary
database, media volume, credentials and CA. After the drill discard the dedicated
Elk checkout and remove the test image with `docker image rm fedis:m10-13`.
