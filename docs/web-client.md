# Web client

## Decision

Fedis gets its own web client, a single-page app written in **Svelte**.
The code lives in `web/`. The Fedis binary serves it from the instance's
own origin. Members read and write there, staff work through
[one queue](staff-workspace.md). The [design](web-design.md) makes the
audience of every post visible and keeps everything else quiet.

- **One API for all clients.** Use the Mastodon v5.0.4 routes and
  entities. Close a [gap](#what-is-missing-today) in the backend first
  so that Elk and mobile apps gain from it too. Add a Fedis extension
  only where the reference has no API.
- **Less is more.** Leave a feature out before adding a setting for it.
  The [omissions](#left-out) are part of the design.
- **The server decides.** The client hides actions a member cannot take.
  Fedis still checks every request.

Elk and Mastodon for Android remain supported clients.
[M11](tasks/m11.md) covers reading, [M12](tasks/m12.md) taking part,
[M13](tasks/m13.md) accounts and teams and [M14](tasks/m14.md) moderation
and administration.

## What is missing today

HTTP probes ran against Fedis 0.6.2 (`d749bf9`) with a fresh PostgreSQL 19
database, two synthetic local accounts and the configured Host. The rows
on credentials and single posts come from the source. [M11](tasks/m11.md) has
closed the gaps in addresses, images and sign-in, [M12-01](tasks/m12.md#m12-01) and
[M12-02](tasks/m12.md#m12-02) those in conversations, [M12-03](tasks/m12.md#m12-03)
the one in links, [M12-08](tasks/m12.md#m12-08) the one in edits,
[M12-11](tasks/m12.md#m12-11) those in blocks and followers and [M12-12](tasks/m12.md#m12-12)
those in mutes, so their rows are gone.

| Area | Observation | Task |
| --- | --- | --- |
| Appeals | They exist only as JSON endpoints without a page. | [M14-12](tasks/m14.md#m14-12) |

## Stack and layout

| Choice | Reason |
| --- | --- |
| [Svelte 5](https://svelte.dev/docs/svelte/overview) and strict TypeScript | Components compile to small modules. Types describe the API entities. |
| [Vite](https://vite.dev/guide/build) | Static files with hashed names and an HTML page without inline scripts |
| Our own router on the [Navigation API](https://developer.mozilla.org/en-US/docs/Web/API/Navigation_API) | Current browsers handle links, history and scrolling themselves. In an older one each link loads a page as usual. |
| Plain CSS with custom properties | The [tokens](web-design.md#color-and-type) replace a CSS framework. |

SvelteKit is Svelte's [recommended framework](https://svelte.dev/docs/svelte/getting-started).
We skip it because Rust is the server here. Its documentation
[prefers server rendering](https://svelte.dev/docs/kit/single-page-apps)
to the single-page mode we need, which leaves routing as the gain.
Reconsider if our router outgrows about 150 lines.

```text
web/
├── index.html
├── package.json
├── package-lock.json
└── src/
    ├── main.ts       Start the shell
    ├── shell/        Router, navigation, preferences and shortcuts
    ├── api/          Requests, entities and the live connection
    ├── parts/        Shared interface parts and tokens
    ├── words/        English and German texts
    ├── read/         Home, conversation, profile and search
    ├── write/        Composer and attachments
    ├── account/      Sign-in, settings and team
    └── staff/        Queue, people, servers, instance and log
```

Group code by feature as in the [Rust library](project-structure.md).
Keep Svelte the only runtime dependency. Justify any other in the task
result. Load each area on demand.

`package.json` pins exact versions and `web/.npmrc` disables install scripts.
TypeScript stays at 6.0 for now. `svelte-check` still calls its
[TypeScript 7 mode](https://github.com/sveltejs/language-tools/tree/master/packages/svelte-check#typescript-7-experimental)
experimental and `typescript-eslint` accepts versions below 6.1.

## Delivery

[`build.rs`](../build.rs) embeds the built client in the binary and
[`src/web.rs`](../src/web.rs) serves it. One file still serves one instance
and the client always matches its server.

- `serve` offers the client since [M12-18](tasks/m12.md#m12-18). `FEDIS_WEB_CLIENT=0`, or any
  other value but `1`, turns it off. Its addresses then return 404, as in a build
  without the client. This includes the pages that posts, profiles and hashtags
  link to. Apps and other servers do not need them.
- `cargo build` works without Node. Without a built client, its addresses
  return 404 as before. The [release image](../README.md#container-image)
  builds the client in a pinned Node stage and fails without it.
- Serve the same `index.html` for every [client address](#addresses) with
  `Cache-Control: no-cache` and an ETag. Files under `/assets/` carry a
  hash in their name and stay cached for a year. [Vite](../web/compress.ts)
  adds a Brotli copy of each file that shrinks by at least a tenth. Fedis
  sends it when the browser accepts it.
- List the client addresses explicitly in Rust. Unknown paths keep
  returning 404. API paths never fall back to HTML.
- Compute ETags from the content and the headers sent with it. A changed
  policy then replaces a cached page. Answer a missing file under `/assets/`
  with `no-store`, because another release may have it.
- `/worker.js`, `/manifest.webmanifest` and the icons in [`web/public`](../web/public) keep their
  names, so they have `no-cache` and an ETag as well. The worker gets a policy of its own that
  allows nothing but requests to Fedis.
- Stop the Rust build at any other file in `web/dist` that has no address or
  content type yet.
- Leave personal data out of the page. It arrives through the API.

Send this policy and `Referrer-Policy: no-referrer` with the page. Fedis
[proxies remote media](media.md#remote-cache), so the client never contacts
another origin.

```text
default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' blob:;
media-src 'self' blob:; connect-src 'self'; font-src 'self'; manifest-src 'self';
worker-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none';
require-trusted-types-for 'script';
trusted-types svelte-trusted-html fedis-html fedis-worker
```

A throwaway prototype with Svelte 5.63.0 and Vite 8.4.5 ran under
equivalent policies in Chromium 161, Firefox 162 and WebKit 27.2. Lazy
pages, transitions, images from memory and a WebSocket to the page's own
origin worked. Each engine refused to register a service worker by a plain
address, so the `fedis-worker` policy admits exactly [that address](#alerts-on-a-device). Runtime
and router took 16 KiB of Brotli-compressed script.

## Addresses

Use [Mastodon's paths](https://github.com/mastodon/mastodon/blob/v5.0.4/config/routes/web_app.rb#L7-L36)
where a page has the same purpose. Habits, bookmarks and share buttons
keep working.

| Address | Page |
| --- | --- |
| `/` | Front door for visitors, home after sign-in |
| `/@alex`, `/@carol@peer.test`, `/@alex/42` | Profile and conversation |
| `/@alex/with_replies`, `/@alex/media` | The other parts of a profile |
| `/@alex/followers`, `/@alex/following` | [Lists of people](#following-muting-and-blocking), only for members who act for Alex |
| `/home`, `/tags/{tag}` | Reading |
| `/public`, `/public/local` | [Public posts](#public-posts-and-lists) of all known servers and of this one |
| `/notifications`, `/notifications/mentions` | [Inbox](#the-inbox), with everything or mentions only |
| `/notifications/requests`, `/settings/notifications` | [People who wait](#people-who-wait) and the rules that make them wait |
| `/settings/access` | [How you sign in](#managing-sign-in-and-access), where you are signed in and which apps have access |
| `/settings/alerts` | [Alerts on this device](#alerts-on-a-device) for one profile |
| `/notifications?alert=7&profile=2` | The inbox at the entry of an [alert](#alerts-on-a-device) that somebody has tapped |
| `/settings/profile` | [The profile and the habits](#editing-the-profile) of a member |
| `/settings/team` | [What you can do](#working-as-a-team), your invitations and, for owners, the team |
| `/lists`, `/lists/7`, `/lists/7/members` | [Your lists](#public-posts-and-lists), the posts of one and the people on it |
| `/bookmarks`, `/favourites`, `/follow_requests`, `/blocks`, `/mutes` | Your own collections |
| `/publish`, `/publish?reply=42`, `/publish?edit=42`, `/share?text=…` | Composer, alone, with a post to answer or to edit or with a text. Opening it never publishes. |
| `/search?q=…`, `/search?q=…&type=accounts` | [Search](#searching), with the best results or all of one kind |
| `/authorize_interaction?uri=…` | [Open a person or post](#arriving-from-another-server) that another server handed over |
| `/recover` | [Recover access](#recovering-access) with an email and a recovery code |
| `/appeal` | [Decisions and appeals](#decisions-and-appeals), with a code sent to your email |
| `/about`, `/about#privacy` | [What this instance says about itself](#about-the-instance) and its privacy policy |
| `/settings`, `/settings/…` | Your account |
| `/admin`, `/admin/instance` | [Staff workspace](staff-workspace.md#five-places) with its first place, and the settings of the instance |
| `/admin/reports`, `/admin/reports?resolved=1`, `/admin/reports/7` | [Waiting cases, closed cases](staff-workspace.md#working-through-the-queue) and one of them |
| `/admin/appeals/7` | [One appeal](staff-workspace.md#answering-an-appeal) next to the same queue |
| `/admin/accounts`, `/admin/accounts?q=alex&restricted=1`, `/admin/accounts/7` | [Profiles that staff look for](staff-workspace.md#looking-up-people) and one of them |
| `/admin/domain_blocks` | [Server rules](staff-workspace.md#managing-servers) |
| `/admin/action_logs` | [Audit trail](staff-workspace.md#reading-the-log) |

`/signup`, `/enroll` and `/oauth/consent` remain [server pages](web-design.md#pages-of-the-server).

Every local profile and post has a permanent identity and a page. Clients and
peers receive both, the first as `uri` or `id` and the second as `url`.
[`addresses.rs`](../src/addresses.rs) derives one from the other by the path
alone. The answer then reveals nothing about whether an account or post exists.

| Address | Browser | ActivityPub |
| --- | --- | --- |
| `/users/alex`, `/users/alex/statuses/42` | 302 to the page | Document |
| `/@alex`, `/@alex/42` | Page | The same document |

- Whoever gives HTML a higher weight in `Accept` than `application/activity+json`
  and `application/ld+json` is a browser. If the weights are equal or only
  ActivityPub is named, send the document. Anything else gets what the address
  stands for. All these answers vary by `Accept`.
- Documents keep their [signature checks](federation.md#request-signatures-and-remote-fetches)
  at both addresses. The signature covers the address that was asked for.
- A peer may name a local post by its page in a reply, like, boost, quote or
  report and when it answers a quote request. Fedis replaces it with the identity as soon as the activity arrives.
  Search accepts [both addresses](search.md#explicit-resolution-in-m8-05).
- A profile keeps its identity after a change of its handle, but its page follows.
  The document at `/@name` belongs to whoever has that handle now. The page of a
  post always uses the handle in its identity.
- Fedis has no way yet to change the handle of a local profile. The redirect must
  not look it up, so it would lead to the page of the old handle. A task that adds
  such a change also has to lead that page to the new one.
- The page of a boost has the ID of the boost and shows the original.

## Moving between pages

[`places.svelte.ts`](../web/src/shell/places.svelte.ts) maps each address to
the code of its page. A test compares the list with
[`src/web.rs`](../src/web.rs). Links to any other address go to the server.
[`router.svelte.ts`](../web/src/shell/router.svelte.ts) handles the rest.

- Plain links and `location.assign` work with and without the Navigation API.
- Who asks decides what an address shows. Visitors sign in at the address
  of a member's page and then find that page there. Mark such a page with
  `members`. `/` is the front door for them and home for members. Somebody
  who has to choose a profile does so at any address.
- Every other page offers visitors the [sign-in](#signing-in) in a dialog above
  it. The address stays and the history gets no entry. Nothing has to remember where
  somebody came from, and no link can lead them elsewhere. A step back closes the
  dialog together with its page, a reload closes it alone.
- A sign-in, a sign-out and another profile rebuild all pages, like a reload.
  Nothing on screen outlives the profile it was loaded for.
- Conversations, profiles and cases are details. A detail keeps the list it was
  chosen from. From 72rem both are visible, below that the detail covers the
  list. The history entry remembers the list, so a reload brings both back.
  Without the Navigation API a detail stands alone. The close button and Escape
  dismiss the second pane and return to its list, even after following links
  within the detail. Escape goes to an open menu or dialog first.
- The parts of a profile are pages of their own, so each has an address and a
  place. Another part begins where the last one stood, with the focus on the
  same link. A second pane slides in only if there was none before.
- A new page starts with the focus on its title and a conversation on the
  chosen post. On return from a detail the focus goes back to the link or post
  that opened it. If that post is gone, the next one has taken its place. On
  return to a list of posts the focus goes to the post that had it, or to the
  first one on screen.
- A list of posts [returns to its place](#keeping-the-place) by itself. The
  browser scrolls all other pages.
- A component finds the connection with `getApi()` and its page with
  `getPlace()`. Pass the page's `signal` to every request. It ends with
  the page.
- Pages wait for the first `open`. If that or the code of a page does not
  arrive, one button loads the page again. This also helps after an update
  has replaced the files.
- Language, color scheme and the key switch live in `localStorage`, each
  under its own key. Until somebody chooses, the browser's settings apply.
  A [recovery](#recovering-access) keeps its deadline there for at most five minutes.

WebKit reports the state of a history entry from before its last update as
`destination.getState()`. The router reads it from `navigation.entries()`.
Firefox restores the scroll position of an entry although the router asked it not
to. The router therefore sets `history.scrollRestoration` to `manual` before it
leaves an entry whose list stays on screen.
Firefox 162 can lose the later entries on the way back in a tab with more than 50.
It then reports no current entry and no key for the destination. The router opens
such an address like a new page, without its place.

## Signing in

The page never stores a token. It keeps a short-lived bearer in memory and
asks for a new one after a reload. RFC 10017 describes this arrangement as a
[token-mediating backend](https://www.rfc-editor.org/rfc/rfc10017.html#name-token-mediating-backend).
Every API route keeps its single authorization path, the bearer.

| Credential | Where it lives | What it allows | Initial lifetime |
| --- | --- | --- | --- |
| [Browser session](authentication.md#m3-07-session-interface) | Existing `__Host-fedis` cookie | Sign in, change credentials, approve apps | Unchanged |
| Browser grant | `__Host-fedis-web` cookie with `HttpOnly` and `SameSite=Strict` | Obtain a client bearer after a reload | 30 days after last use, 400 days in total |
| Client bearer | Memory of one tab | Ordinary client scopes for one profile | One hour |
| Staff bearer | Memory of one tab | Admin scopes for the designated profile | 30 minutes, never renewed silently |

`POST /browser` takes JSON actions like the existing
[session endpoints](authentication.md#m3-08-passkeys) and requires the
configured `Origin` on each. The [interface](authentication.md#m11-03-browser-grants)
lists answers and limits.

| Action | Needs | Result |
| --- | --- | --- |
| `remember` | Signed-in session and CSRF header | Sets the grant cookie for this browser |
| `open`, optional `membership` | Grant cookie | Client bearer, that profile's credential account and all profiles with role and effective permissions |
| `elevate` with `membership` | Session, CSRF header, a login verified within five minutes and a live [appointment](moderation.md#who-can-act) of that profile | [Staff bearer](authentication.md#m14-01-staff-bearers) |
| `forget` | Nothing | Signs this browser out. Ends the grant, all its bearers and an open session |

- The instance's own pages are the first party and need no consent screen.
  Application 0 is reserved for them. No other client can use it.
- Store digests only. End the grant and its bearers on sign-out, login
  disablement and [account recovery](authentication.md#m3-17-account-recovery).
  Losing a membership ends the bearers for that profile.
- The staff bearer belongs to the login and not to the browser grant. It ends
  with either the login or the appointment, and the grant never yields one.
- Sign out of both cookies at once. A session left open could otherwise
  create the next grant on a shared computer.
- Ask people with several profiles which one to use. Never pick one for them.
- A browser grant never counts as a fresh login. Changing credentials
  or team access still needs the session.
- People see their browsers and end others through
  [`POST /access`](authentication.md#m13-02-access). An ended browser gets 403
  from `open` and 401 for its bearer.
- Remember only the last profile's membership ID in the browser. Each tab
  keeps its own through a reload, and a new tab starts with the last choice.
  Signing out clears it, so people with several profiles choose again.
- Signing out reaches every open tab at once. A page that the back button
  brings back is loaded again if the person or the tab's profile has changed. A sign-in opens the other tabs of
  a visitor as well, even while the choice of a profile is still open.
- End a login that is still open before asking for a passkey or a password.
  It would refuse the credentials of anybody else.
- A visitor without a cookie gets an answer without a new session row.
  Start a session once somebody chooses to sign in.

[`SignIn`](../web/src/account/SignIn.svelte) leads through the steps and
[`acting.ts`](../web/src/shell/acting.ts) remembers the profile. A page opens the
dialog with `getSignIn()`, which is undefined for everybody but visitors. Browsers that
cannot read the server's passkey options in JSON start with the password.

Persistent browser storage would hand a token to [any injected
script](https://cheatsheetseries.owasp.org/cheatsheets/HTML5_Security_Cheat_Sheet.html#local-storage).
Mastodon's web client also uses a [token owned by the login session](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/session_activation.rb#L59-L73).
Fedis adds an expiry and keeps it out of the page source.

### Staff work

[`Desk`](../web/src/api/staff.ts) is the only way to the staff API. It keeps the staff bearer as a
[`Pass`](../web/src/api/pass.svelte.ts) in the memory of the tab, bound to the acting profile, so another profile, a sign-out and a reload each leave none. No other request can use it.

- A page of the workspace that opens uses a login of the last five minutes without a word. If there is none, the
  page shows a button and nothing else. It never opens a dialog by itself.
- Fedis refuses an ended bearer before it does anything. The page then asks for a login in a dialog, keeps
  everything that has been typed and repeats the request once.
- Closing the dialog changes nothing. A login without staff rights for this profile gets a sentence of its own.
- Whoever loses the appointment keeps the text on screen, but can no longer save it.
- The [queue](staff-workspace.md#working-through-the-queue) is the only place that refreshes by itself. It never asks for a login on its own.

## About the instance

Everybody can read `/about`, which the front door and the menu behind "You" link. It shows name, domain, short
description, rules, contact, languages, the long text and the privacy policy. The front door has the name, the short
description, the rules and the contact. [`Introduction.svelte`](../web/src/read/Introduction.svelte) serves both and the
[preview for staff](staff-workspace.md#editing-them-in-the-workspace).

- `/about` says so if there are no rules, no contact or no privacy policy. The front door leaves out what is missing.
- The long texts arrive as HTML and pass through the same [filter](#untrusted-content) as posts. Rules and the short
  description are plain text. `paragraphs` in [`content.ts`](../web/src/read/content.ts) escapes them and makes links of
  addresses, with the same rules as `fedis.text_html` on the server. The preview uses it for all of them, so hashtags become links only once
  they are saved.
- `configuration.urls` in [`/api/v2/instance`](compatibility.md#m14-03-addresses-of-the-public-pages) leads other
  clients to both addresses.

## Managing sign-in and access

`/settings/access` belongs to the person and not to the acting profile.
[`Methods.svelte`](../web/src/account/Methods.svelte) shows what
[`POST /access`](authentication.md#m13-02-access) lists, and
[`access.svelte.ts`](../web/src/account/access.svelte.ts) decides when a login has to be repeated.

- Every change needs a complete login of the last five minutes. If it is older, the same
  [`SignIn`](../web/src/account/SignIn.svelte) opens in a dialog, and the change goes on afterwards. Whoever closes the
  dialog changes nothing.
- Setting a password starts with at least three minutes left and adding a passkey with one, because both wait for a
  device. Only a passkey permits a new password.
- Repeat only the first request of a step after a 403. Anything later would ask the device twice.
- The page keeps the form token of the session that `list` has answered. If somebody else signs in beside it, the next
  change fails instead of reaching them. Without a login the page shows nothing about the person.
- A password counts once its second step is confirmed. If that comes too late, the dialog begins again with the same
  password and a new key for the app.
- A passkey gets its name in a second request. If that fails, it stays without one.
- Passwords, the key of the app and recovery codes exist only in a component. Closing its dialog drops them. None
  reaches the storage, the history or an address. Only a button copies one into the clipboard.
- Fedis draws the QR code, so the client needs no library for it. Its colors stay the same in every scheme. There is no
  `otpauth:` link, because a browser without such an app would keep the address.
- On paper only the recovery codes and the names of login and server appear, however somebody prints the open dialog.
- After each step and each closed dialog the page reads the list again. It then shows whatever a lost answer has changed.

Browsers that cannot read creation options in JSON still show and end access, but add no keys.

## Recovering access

Every sign-in form leads to `/recover`, also the one for an app and that of `/enroll`. [`Recovery`](../web/src/account/recovery.svelte.ts) takes the steps of
[account recovery](authentication.md#m3-17-account-recovery) and
[`Recover.svelte`](../web/src/account/Recover.svelte) shows them.

1. Ask for the email. The page says the same for every address. Whoever has the email already goes on without asking.
2. Enter the code from the email and a recovery code. Fedis doesn't tell which one is wrong.
3. Create a passkey. This changes nothing yet, and "Cancel" ends the recovery.
4. Read what ends and use the new passkey. Only this signature replaces everything else.
5. Sign in with it. [Sign-in and access](#managing-sign-in-and-access) opens and asks for new recovery codes.
   Somebody with several profiles chooses one before that.

- A recovery code is used up in step 2, so the page must not waste it. `fedis-recovery` in `localStorage` holds nothing
  but the time until which step 3 is possible. The page writes it before both codes leave and goes on with step 3 if the tab was
  closed since. The permission itself is the session cookie, which no script can read.
- If the answer to step 2 gets lost, "Continue" compares the session first. Another one means that the codes were right. Fedis then
  gets no second pair.
- If step 3 is too late, the recovery is over and needs another code. A device that refuses or a lost connection ends nothing.
- If the answer to step 4 gets lost, the new passkey may already be the only way in. The page says so and offers to sign in.
- Codes exist only in the component and disappear once they were right.
- Somebody who is still signed in here finds a link to [sign-in and access](#managing-sign-in-and-access) and may sign out first.
  Recovery needs a browser that Fedis doesn't know, and signing out by itself could take the last access.
- A browser that cannot read creation options in JSON says so before anybody uses up a code.

## Decisions and appeals

Open `/appeal` from a moderation warning, Settings or a failed sign-in. It
works for a visitor, a frozen login and a login with no profile to use.
Request a code by email or enter the one you have. The newest code works
for 15 minutes. A request returns the same answer for any address.

The page shows decisions newest first with their reasons, rule text, effects,
deadlines and appeal outcomes. It refreshes while visible every 30 seconds
and when the reader returns to the tab. Each decision allows one appeal of
up to 2,000 characters, shared by its eligible owners. They all see its
outcome. The page shows the submitted text only to its author. The code and
unsent text stay in the open page's memory. A new code opens a fresh reading of
the inbox.

See the [appeal API](moderation.md#appeal-inbox-and-review) for the return
codes and the rules that decide who can read or submit.

## Working as a team

`/settings/team` shows all members of a profile what they can do and lets them leave. The person finds invitations
there, whichever profile they act for, and owners find the whole team. [`Team`](../web/src/account/team.svelte.ts) reads
[`POST /team`](accounts.md#m13-05-team-access) and [`Change.svelte`](../web/src/account/Change.svelte) leads through every change.

- **Words.** [`rights.ts`](../web/src/account/rights.ts) turns a role and its permissions into 21 abilities, and the
  [texts](../web/src/words/rights.ts) name these. An ability can need two permissions. Writing in private also needs reading
  there, and a boost also needs the right to publish. An exception lets an editor read posts to followers but never write them.
  Nothing deletes a profile yet, and the text says so.
- **Compare first.** Each step asks Fedis for a preview, shows it as before and after and only then makes the change. It
  names whoever gains access to all earlier private mentions. If somebody else has changed something in between, the dialog shows what has
  really happened.
- **Login.** The roster and every change need a login of the last five minutes. It is repeated as for
  [sign-in and access](#managing-sign-in-and-access). The page asks `/access` first, which ends the login of anybody
  else. An older login still shows invitations, but accepts none.
- **Up to date.** The page reads the team again every minute for as long as that needs no login. Invitations disappear when they expire.
- Whoever accepts keeps the acting profile and finds the new one in the menu. Whoever leaves goes on with what remains.

An invitation causes no message, so the page asks the owner to tell the person where to look. Nobody can decline one. It ends after
24 hours.

### Changed rights

Every change ends the bearers of that member, and Fedis closes the stream. The client then renews its bearer within
seconds. [`Connection`](../web/src/api/connection.svelte.ts) compares the permissions before and after.

| What has happened | What the open client does |
| --- | --- |
| Reading posts to followers or private mentions is over | Discards everything it has read and begins the page again |
| Any other change | Keeps the page. Buttons and audiences follow at once, and nothing that somebody has typed is lost. |
| The membership is over | Discards everything and offers the remaining profiles |

A notice says what is gone and what is new. Without a connection the next request finds out. The [draft](#unsent-texts) stays in
each case.

## Requests and state

- Send every request through one module. It adds the bearer, reads `Link`
  and `Retry-After`, recognizes [206](timelines.md#switching-and-rebuilding-in-m6-04)
  and cancels requests for a page that was left. One renewal serves all
  requests that meet an expired bearer.
- Keep each status, account and relationship once by ID. Lists hold IDs.
  An edit then appears everywhere at once.
- Discard all of it when the profile changes. Members of one team can
  have [different rights](accounts.md#individual-permissions).
- Show a like, boost, save or follow immediately and take it back if the
  request fails. Wait for the server before confirming a publication,
  deletion or staff decision.
- Retry reads automatically. Repeat a publication only with the same
  [idempotency key](posts.md#publishing-in-m4).
- Read limits from `/api/v2/instance`. Never copy them into the client.

[`web/src/api`](../web/src/api) implements this since [M11-05](tasks/m11.md#m11-05).
[`Connection`](../web/src/api/connection.svelte.ts) sends requests for one tab.
Routes are plain functions that take it, so each area loads only its own.

| Situation | Behavior |
| --- | --- |
| Bearer | Renewed by the next request after nine tenths of its lifetime or after a 401. All waiting requests share the renewal. |
| Read without a usable answer | Three attempts with full jitter of up to one and two seconds. Broken JSON and 20 seconds of silence count as no answer. |
| `Retry-After` | A read waits up to five seconds and then repeats. Anything longer fails at once with the number of seconds. So does 429 without the header, with no number. |
| Write | Sent once, whatever happens. After a 401 the person repeats it with a new bearer. |
| Upload | A write that reports its progress. Only 20 seconds without any end it. It uses `XMLHttpRequest`, because `fetch` cannot tell what has left. The browser then adds the cookies, but the API still reads only the bearer. |
| Page left | Its signal cancels its requests and pauses. A shared renewal continues for the others. |
| Profile changed or signed out | Requests, bearer and store go at once. A late answer finds no store. |
| Grant ended | The same, and waiting requests report that the person is signed out |
| Profile out of reach | The same, but the person can choose among the remaining profiles |

The [store](../web/src/api/store.ts) numbers requests and removals in order.
A slow answer cannot undo a later edit or bring back a post removed after
it was requested. A late 404 cannot remove what a later request has loaded.
Access may return, so a later request brings a post back.

A page names the posts and people it needs with `hold` until it is left. Their
authors, the originals of boosts and quoted posts stay with them, and so does the
acting profile. The store drops everything else within a second of an answer or
of leaving a page. The next page can take over a post in that time. Whatever
arrived while a request was open waits for its end, at most 20 seconds. That
answer could otherwise undo an edit or bring back a deleted post. The same rule
ends the record of a removal. If the quote inside a quoted post is dropped,
that post no longer mentions one until it is loaded by itself.

Some copies lack parts. A quoted post comes without its own quote and card
and a post without the bio and fields of a remote author. The store keeps the
last complete answer next to the last copy and fills the gaps, whichever
arrived first. An empty image or a `null` card is no gap, because Fedis
withholds both for restricted authors.

## Unsent texts

[`Composer.svelte`](../web/src/write/Composer.svelte) shows the one draft of a
profile, and [`draft.svelte.ts`](../web/src/write/draft.svelte.ts) keeps and
publishes it. A new page that writes shares it through `getDraft`.

- `sessionStorage` holds the drafts of a tab under the
  [membership](../web/src/shell/drafts.ts) that wrote them. They survive a reload,
  and no other profile or person sees them. A duplicated tab has its own copy.
- A draft for a lost profile stays as well. It appears where the person chooses a profile or writes, and can only be
  copied or discarded. A returning member has another membership, so it never becomes a draft of that profile again. Each draft
  names all memberships of its writer. After a reload it stays only if the person still has one of them. Whoever has lost
  the last profile keeps it until then.
- A member who may not publish any more finds the text in place of the composer.
- Signing out removes them in all tabs, because the computer can be shared. The
  tab somebody uses for it asks first if it holds one. A sign-in that ends by itself
  keeps them for the same person. Closing a tab asks nothing, because a browser
  cannot tell that from a reload.
- The [files](#attachments) of a draft belong to it. Whoever discards or replaces it
  retires them as well.
- The first attempt to publish creates the idempotency key. It stays, together with
  everything that was sent with it, until Fedis confirms the post or refuses it. This
  also covers a reload in the middle.
- The same key returns the first post even if the text or its recipients have changed
  since. The client compares both. If the changes are missing in the post, or nobody can tell, they
  stay in the composer with a link to that post. The next attempt gets a new key.
- Fedis forgets a key after an hour. The client then first looks for the post among
  all that the profile has published since. Only the same text counts as published. The
  [links that Fedis has set](posts.md#links-in-m12-03) tell which text that was. If
  just the parameters of a link differ, Fedis may have removed them as tracking or
  it is another post. The text then stays as well.
- A publication goes on if somebody leaves the page. A notice then tells the result.

For example, Alex posts "Dinner at six" in a tunnel and gets no answer. Alex changes
it to "Dinner at seven" and posts again. Fedis has the first post, so Alex reads that
a version of it is out and still has the new text.

[`length.ts`](../web/src/write/length.ts) counts like the
[server](posts.md#edits-media-and-polls) with the limits from `/api/v2/instance`.
Without them only the server counts. `/share` joins `title`, `text` and `url` with
spaces, as in Mastodon v5.0.4, and gives way to `/publish`. A reload or a step back
thus never brings the text again. If there is a draft, it asks which one to keep.

## Replies and recipients

[`Write.svelte`](../web/src/write/Write.svelte) loads the post in `/publish?reply=42`
and hands it to `Draft.answer`. The address alone decides until somebody writes
something. From then on the draft holds the post, and `/publish` shows it as well.
Any other draft stays until its author agrees to replace it.

| Post you answer | Reply starts for |
| --- | --- |
| Public or quiet public | The same audience |
| Followers, by you or somebody you follow | Your followers and the people named |
| Followers, by anybody else | The people named. The author has chosen you as a reader. |
| Private mention | The people named |

- A narrower audience that you have saved for new posts comes first. Choosing a wider
  one is possible and says what it means.
- The people named are the author and the `mentions` of the post, without yourself. Those
  that Fedis does not know [are missing](posts.md#names-in-remote-posts-in-m12-02a).
- They stand in the text, because a reply alerts only whom it names. A private mention
  alerts its recipients by itself, so its text begins empty. Whoever then chooses a wider
  audience finds the missing names in the text.
- `recipient_ids` contains exactly the names in the list. A name in the text never
  adds anybody, not even one from the suggestions. [`names.ts`](../web/src/write/names.ts)
  finds names as the server does, and somebody has to press "Add @dave". Only then does
  Fedis ask another server for a person it does not know.
- Your followers are other people than those of the author. For example, Carol asks her
  followers about tea. Alex follows her and answers "Gladly" to his own followers. Carol can
  read it because she is in the list. Her other followers cannot.
- A `limited` post looks like one for followers in the API. If you follow its author, the
  reply starts for your followers and names them in the first line.

Suggestions come from `/api/v1/accounts/search` and `/api/v2/search`, 0.2 seconds after
the last key and from two characters on. The next key cancels the request. A search that
fails suggests nothing and reports nothing.

## Editing and deleting

The author's members find "Edit post" and "Delete post" under "More" wherever a post itself
appears. [`audiences`](../web/src/api/writing.ts) knows which role may change which posts.
Whoever may edit one may delete it as well.

`/publish?edit=42` reads the post and its [source](posts.md#complete-edits-in-m12-08) anew and
hands both to `Draft.edit`. An edit is a [draft](#unsent-texts) like any other, so it survives
a reload and another draft never disappears without a question.
[`version.ts`](../web/src/write/version.ts) compares what is there now with what was opened.

- Only what has changed is sent. If one member changes the text and another the warning, both
  changes count. The quoted post, the readers and the quote policy stay and cannot be chosen.
- Fedis takes the last edit without a question. The client therefore reads the post again
  before it saves. If it has another version than the one on screen, nothing is sent, the page
  says so and links to it, and the button becomes "Save anyway". An edit that arrives between
  these two requests goes unnoticed. The earlier versions still have it.
- After a lost answer the post itself tells whether the edit has arrived. Then all that it
  changed is there. Until the next attempt has found out, the page doesn't call it a change
  by somebody else. Links can lack parameters that Fedis has removed as tracking. The client
  then sends the text once more, which changes nothing, so no correction can get lost.
- A poll that nobody touches is not sent, because Fedis counts it as a change every time.
  With a new answer or another mode [all votes go](posts.md#edits-media-and-polls), and the page
  says so before. The poll keeps its end unless somebody chooses a new duration. A poll that
  has ended needs one. Fedis only takes a number of seconds, so a wrong clock moves the end.
- Files of the post stay with Fedis when somebody removes them, because its history needs them.
- If the post is deleted in the meantime, the text can become a new post. The files are gone.
- After saving, the reader returns to the page the edit began on, where the list or the
  conversation [finds its place](#keeping-the-place). If the tab has loaded the composer anew
  from its address, the post takes its place.

A deletion asks once and waits for Fedis. A post that was gone already counts as deleted, so a
second attempt after a lost answer succeeds. The next post takes the focus, and the post above a
deleted reply is read again because of its count. If the page was
about the deleted post, the reader returns to the page before or else sees the profile.

## Quotes and decisions

`/publish?quote=42` works like a reply. `Draft.quote` takes the post, and
[`quote_approval`](posts.md#who-may-quote-in-m12-05a) decides what is possible.

- `denied` has no link. Whoever opens the address anyway reads that the author doesn't
  allow it.
- With `manual` or `unknown` the author decides and has to read the quote first. The server
  of a remote author has to read it as well. Both leave only the public audiences.
- A quote starts no wider than the quoted post. For an own post for followers a wider one is
  possible, and the first line says that not everybody sees the quoted post then.
- After a lost answer the client recognizes its post by the text and the quoted post. Before
  an approval Fedis doesn't say which one that is. A text found later on the profile then
  stays in the composer next to a link to that post.

[`Quote.svelte`](../web/src/read/Quote.svelte) shows a quote and the buttons for its
[`decisions`](posts.md#requests-and-decisions-in-m12-05a). It never works out permissions
itself. After each decision it loads the post again, also if the decision came too late
because another member was faster. If only the answer got lost, the post shows that the
decision counts, and nobody hears of the failure.

## Polls

[`Question.svelte`](../web/src/write/Question.svelte) asks and
[`Poll.svelte`](../web/src/read/Poll.svelte) shows a poll and takes the vote.
[`question.ts`](../web/src/write/question.ts) checks the answers with the limits that
`/api/v2/instance` publishes under `polls`.

- An empty field waits below the answers until the last one is in use. Empty answers and
  the spaces around the others are not sent.
- A post has files or a poll. `Draft.ask` adds none to a draft with files, and `Files`
  refuses a file while there is a poll, however it arrives. Removing a poll keeps its
  answers until the draft is gone.
- After a lost answer the client recognizes its poll by the answers, the mode, the
  duration and whether the result is hidden. Nobody can tell the latter after the end.
  A text found later on the profile then stays in the composer next to a link to that post.
- Everybody sees the result at once, unless its author hides it until the end. That
  choice exists for authors who don't want to influence anybody, so there is no button to
  show it.
- Members vote on every page that shows the post itself, but not in a quoted or answered one
  and not in an own poll. Fedis would accept an own vote, which Mastodon
  [refuses](compatibility.md#m12-07-votes-of-the-author). Whoever may not vote for a profile reads why.
- The answer to a vote goes into the store right away. A request from before cannot take it
  back, not even if it brings an edit of the text. After a refusal or a lost answer the
  client reads the post again and says what counts, for example that the profile has voted
  in another tab.
- A minute before the end the page sets a timer. Up to three seconds after the end it reads the
  post again, at random, so that not everybody asks at once. Only Fedis decides whether
  the poll has ended. If a clock is wrong or nobody answers, the page asks again every 30 seconds.
- Another server counts the votes of its polls. The page says so to those who have voted,
  because their vote can be missing in the result for a while.

## Likes, boosts and saved posts

"Boost", "Like" and "Save" stand below every post itself.
[`Reactions.svelte`](../web/src/read/Reactions.svelte) shows them and
[`react`](../web/src/api/reacting.ts) sends them. They always apply to the original, so a
list, a boost and a conversation agree.

- The [store](../web/src/api/store.ts) keeps a reaction as a wish above the last answer, and
  each count follows. The wish stands until Fedis has answered a request that was sent
  after it. A slower answer, an edit or an [event](#live-updates) from before cannot take it back.
- For each post and kind only one request is on its way. Whoever taps again meanwhile changes
  the wish, and the next request sends the last one. Five quick taps cost two requests at most.
- After a failure the post itself tells within five seconds what counts. If the reaction has
  arrived after all, nobody hears of the failure. A tap from the meantime is sent next.
  Otherwise the reaction is taken back and the page says why.
  If the post is gone, it leaves the page and its neighbor takes the focus.
- Another tab learns of it within a minute, or with the next answer about this post. Repeating
  what is already so changes nothing in Fedis.
- After a boost a notice says who sees it and offers "Undo". The undo removes the own boost from
  every list. The page at its address goes on showing the original, also if somebody else
  undoes a boost.
- An own boost is no news, so home does not offer it as a new post. It appears with the next ones.
- Only public and quiet public posts [can be boosted](posts.md#boosts-in-m7-03). That needs the
  permission to publish for the same audience as well. An unavailable button stays, and pressing
  it tells the reason.

`/bookmarks` and `/favourites` show what was saved and liked, the last addition first. Both are
in the menu behind "You". They belong to the profile, so everybody who may react for a team sees
its list. For members without this right Fedis sends an empty one, and the page says why.

- Whatever somebody takes off such a list stays in its place, so the same button puts it back.
  It is gone after the page was left or the live connection was interrupted. Once a minute the
  page reads the posts on screen one by one instead of the list.
- A post saved again counts as new and stands at the top the next time.
- A post out of reach is missing without a word, and the list goes on below it. Its entry
  remains and returns with the access.

## Following, muting and blocking

[`Relation.svelte`](../web/src/read/Relation.svelte) says what somebody and the acting profile are
to each other and holds the commands. A profile and a list of people show the most likely one as a
button and the others in a menu. A post offers all of them in "More", for its author. The
relationship is read when that menu opens.
[`Relating`](../web/src/read/relating.ts) sends the commands with
[`relate`](../web/src/api/relating.ts), reports the result and offers the undo.

- The [store](../web/src/api/store.ts) shows a change above the last answer until Fedis has
  confirmed it. For each person only one command is on its way, and the buttons wait for it.
- After a failure the relationship itself tells within five seconds what counts. If the
  command has arrived after all, nobody hears of the failure.
- A block in either direction hides all posts and boosts of that person in the store, so they are
  missing on every page before Fedis has answered. They return if the block fails. A post that a
  later request brings shows that the block has ended elsewhere.
- Follows, mutes and blocks decide what belongs to home, to the inbox and to a conversation, and
  no event says so. After each command `Live.related` therefore treats all pages like after a
  [gap](#live-updates), also in the other tabs of the member. Other devices follow within a minute,
  and so does the end of a mute.
- Another server often accepts a request within seconds. The client looks after two and after
  eight more seconds, unless that person approves followers by hand.

| Command | Undo |
| --- | --- |
| Follow, ask to follow | Unfollow or withdraw |
| Unfollow | Follow again, with the alerts from before. The person has left all [lists](#public-posts-and-lists) and does not return to them. Not offered if the person approves followers, because only they could restore it. The page asks first in that case. |
| Withdraw | Ask again, as a new request |
| Alerts about new posts | The other choice |
| Mute | Unmute |
| Unmute | Mute with the remaining time and the earlier choice about alerts, which other clients can set. A mute that would have ended by now does not return. |
| Block, after a question | Unblock. Both follows stay ended, and question and notice say so. |
| Unblock | Block |
| Remove a follower, after a question | None |

[`People.svelte`](../web/src/read/People.svelte) shows followers, following, requests, muted and
blocked people. They are lists like those of posts. Whoever leaves such a list by a command stays
in its place until the page is left or the connection was interrupted, so the same button puts them back. Fedis tells
[only the profile itself](accounts.md#lists-of-people) who its followers are, and
members without the permission read why they see nothing.

Fedis answers 404 for the profile of a blocked person. As long as the client knows the
person it shows the name, the block and "Unblock". After a reload the page looks like any other
missing profile and leads to the list of blocked people.

## Reporting

The menu of a post and that of a person end with "Report". [`Report.svelte`](../web/src/read/Report.svelte)
is one form above the page. It asks what is wrong, offers the rules of the server, up to 20 posts of the
same person and a comment. [`Report`](../web/src/read/report.svelte.ts) holds it and sends exactly
what is on screen.

- The [shell](../web/src/shell/Pages.svelte) owns the form, not the post. People often delete what
  others report, and the form has to survive that.
- A selected post that disappears leaves the report at once, and the form says so. Fedis refuses a
  report as a whole if one post is missing and doesn't say which. The client then reads each
  selected post again, takes out what is gone and sends nothing until somebody has looked at the rest.
- An empty page of older posts with a link leads on, as [in other lists](#keeping-the-place). One press passes up
  to three of them.
- The choice of another reason takes the rules out of the report, because they leave the page as well.
- For somebody on another server a separate box offers to send the report there. It is never ticked
  beforehand and names what that server gets. Afterwards the page repeats what Fedis has
  answered about it. The client offers no servers of [other people in the conversation](moderation.md#federated-reports).
- While a report is on its way nobody can change it. If its answer gets lost, the client cannot find out whether
  it has arrived. It says so and leaves the decision to the person.
- A closed form keeps its words until the report has arrived, somebody reports another person or the
  profile changes. If the form is closed while the report is on its way, a notice tells the result.
- At the end the page offers to mute or block. A report is impossible through a block, so the menu
  doesn't offer it then.

WebKit 27.2 stops for good if the handler of a click itself calls `import()` for code that needs further files.
The drill found that here, with the keyboard and the mouse and also for the composer. One microtask later it
works, so `openReport` waits for one. Pages are not affected, because the router imports them outside of a click.

## The inbox

[`Inbox.svelte`](../web/src/read/Inbox.svelte) shows the
[grouped notifications](notifications.md#grouped-api-in-m8-10) in the same list as
[posts](#keeping-the-place). New entries therefore wait, and the reader keeps the place.
[`Inbox`](../web/src/read/inbox.svelte.ts) holds the entries and the read position.

- An entry is a group as Fedis sent it, named by its latest event. If somebody joins the
  group, a new entry waits and then replaces the old one. A group can return on an older page.
  The list shows only the latest entry, as long as that is among the 400 it keeps.
- An entry disappears together with its post. If its latest event is withdrawn, the next look
  corrects it. That also reads the entries that wait, because nothing announces a withdrawal.
- An entry that names a person goes with a block at once. Without them a group returns with the
  next answer.
- The unread number counts entries, up to 100. It stands in the navigation and in front of
  the title of the window. Beyond 99 both say "99+".
- [Markers](notifications.md#reading-and-grouping) are shared by all devices of a member. As
  soon as an entry is on screen, the marker moves there and everything below counts as read, as
  in the reference. An entry that waits behind the button stays unread. A hidden tab reports
  nothing until somebody looks at it.
- The client sends the version it knows with each move. After a conflict it reads the marker
  again and goes on only if it has seen something later. So no tab moves it back.
- Whoever looks only at mentions has not seen the rest. `/notifications/mentions` leaves the
  marker alone, and its entries stay unread until "Everything" shows them.
- "New" marks what was unread when the list was opened. It stays until the list begins again.
- Tabs of the same member tell each other with a `BroadcastChannel` to count again. The message
  is empty. Other devices follow within a minute.
- "Dismiss" takes an entry away at once. It returns if the request fails. Fedis removes the
  whole group, also somebody who has just joined it and still waits. "Clear inbox" asks first.
  Both apply only to the acting member.

A follow request is answered in its entry. [`answer`](../web/src/api/alerts.ts) reads the
[number of the request](accounts.md#individual-permissions) and then checks that the entry still
exists. Fedis deletes an entry together with its request, so that number belongs to it.
If somebody withdrew the request, replaced it or a colleague has answered it, the page says so
and the next request appears as a new entry. After a lost answer another press on "Approve"
succeeds if the person already follows. Members without `manage_follows` see why they cannot
answer.

Private mentions appear only to members who may read them, because Fedis leaves them out for
everybody else. The time of the post opens the conversation.

[Staff alerts](notifications.md#staff-alerts) appear for the appointed person on the
designated profile. A report links to its case beside the queue, where the report
comment and any evidence can be read under the queue's usual grants. Sign-ups
link to People. The device settings offer separate opt-ins for reports and
sign-ups to profiles whose roles include that work.

### People who wait

Whatever the [policy](notifications.md#requests-and-policy-in-m12-15) holds back waits as a request.
[`Waiting.svelte`](../web/src/read/Waiting.svelte) shows the newest three at the top of the inbox, and
`/notifications/requests` lists all of them like posts. Both use
[`Request.svelte`](../web/src/read/Request.svelte) and [`Requests`](../web/src/read/requests.svelte.ts).

- A request shows the person, how often they wrote and the first lines of the latest post, or
  its warning. Images of a stranger appear only in the conversation.
- It goes once Fedis has confirmed the decision. There is no undo, because Fedis removes
  dismissed entries and lets an accepted person through from then on. The post itself stays.
- If a colleague was faster, the page says that the request is no longer open.
- Members without `manage_notifications` read why they cannot decide. Those who have it, but
  cannot read everything in the request, read that an owner has to.
- Fedis announces no request. Pages look for them every minute.
- `notifications_merged` says that the entries of an accepted person are in the inbox. They
  can belong anywhere in it, so each page then reads again as after a [gap](#live-updates). What is
  newer than the first entry waits behind the button like all others.

[`Notifications.svelte`](../web/src/account/Notifications.svelte) shows the policy and
[`Choices`](../web/src/account/choices.svelte.ts) sends the changes. A choice counts at
once and offers an undo. Several choices are sent one after the other, and one that fails returns to what
it was. Whoever switches to another profile meanwhile leaves the rest of them behind.

## Alerts on a device

The client can be installed and shows alerts while it is closed. Both need no store and no
other server than the push service of the browser.

[`worker.ts`](../web/src/worker/worker.ts) is the service worker. It becomes one file without
imports. [`Pages`](../web/src/shell/Pages.svelte) registers it two seconds after the first page
of somebody who is signed in. Visitors get none.

- **It stores nothing.** Each page and file comes from the server or the ordinary browser
  cache, so no page mixes two releases. A new worker takes over at once.
- **Without a connection** it answers page loads with a page of its own, which has no script and
  names nobody. It leaves all other requests to the browser.
- **An alert is generic.** The worker takes only the number of the event and of the membership
  from the [message](notifications.md#push-privacy-and-client-compatibility) and uses its own words. It cannot see the language chosen in the settings and
  takes that of the browser. As all alerts read the same, the latest one of a profile replaces the
  one before. A repeated or late one makes no sound.
- **A tap** goes to an open window that acts for the profile. If none answers within 0.3
  seconds, it opens another one. Firefox allows that only for a second after the tap. The inbox
  puts the focus on the entry, even if others have joined its group. If the window acts for another
  profile, the page names the right one and offers to change. It never changes by itself.

[`Alerts.svelte`](../web/src/account/Alerts.svelte) switches alerts on for one profile in one browser.

- The browser asks for permission right after somebody has switched them on, never before.
- "On" means that Fedis knows this device and the browser may show alerts. If the browser has
  replaced its address or the server its key, the page says "off" and the switch registers the device again.
- Whoever has refused learns where to allow it. The page notices the new permission by itself.
- Everything but boosts and likes is chosen at first. The rules for
  [who can notify you](#people-who-wait) apply before that.
- All profiles share the device but not the choice. Switching off tells only Fedis,
  because another profile may still need the device.
- A subscription belongs to the [browser grant and the membership](notifications.md#web-push). It outlives the
  bearer and ends with either of them. After a sign-out the client also ends the registration
  with the push service and removes alerts that are still on the screen.

The drill cannot check everything a browser offers. The rest comes from the documentation of
[installing](https://developer.mozilla.org/en-US/docs/Web/Progressive_web_apps/Guides/Making_PWAs_installable)
and of [alerts in Safari](https://webkit.org/blog/13878/web-push-for-web-apps-on-ios-and-ipados/).

| Engine | Install | Alerts | What we have checked |
| --- | --- | --- | --- |
| Chromium 161 | Yes, in a window of its own | Yes | Installed and started. Simulated messages and taps, because the drill never contacts Google. |
| Firefox 162 | Not on a computer. On Android a shortcut on the home screen opens the browser. | Yes | Encrypted messages from a local push service, with Fedis open and closed |
| WebKit 27.2 | Safari adds it to the Dock or the home screen. | Safari on a Mac, and on an iPhone or iPad from the home screen only | The test build always refuses the permission. So we checked the explanation and the page without a connection. |

## Searching

One field takes names, handles, addresses, hashtags and words. [`Search.svelte`](../web/src/read/Search.svelte)
is the page, and each search has its own address.

- `/search?q=…` shows up to five people, hashtags and posts from a single request. A link leads to all
  results of a kind if there are more. [`results`](../web/src/api/finding.ts) makes pages out of
  the offsets of Fedis, up to the 1,040th result. The order can shift meanwhile, so the list keeps what it has.
- Both pages read what they show again [every minute and after a gap](#live-updates). Deleted posts and those
  that somebody may no longer read then leave. New results need another search.
- [`target`](../web/src/read/target.ts) decides whether a text names one person or post. A whole
  handle, the address of a page here and any HTTPS address on another server do.
  It opens at once and takes the place of the search in the history. The found entry stays in the list next to it.
- The page of a profile, post or hashtag here opens without a search. No other address
  of this client does, because a link must not start anything.
- For a handle Fedis looks among the people it knows. Only if that finds nobody it asks the other
  server, and only for members. Somebody known opens this way even while their server is down.
- A profile or post that merely mentions the address, or somebody whose handle begins the same way, is a result
  and never opens by itself. Without a sign-in nothing is resolved, so the `uri` or `url` of the
  result has to be the same address.
- Fedis serves two searches at a time and answers 503 to others. The client then repeats the
  request, as for [any read](#requests-and-state).
- Below the empty field are links to the [public posts](#public-posts-and-lists), then the operators. Visitors don't see them, because posts are only
  for members. They find people and hashtags, one page of each, and a button to sign in.

### Arriving from another server

Mastodon asks visitors for their handle, looks for the [template in WebFinger](federation.md#finding-an-account) and
sends them to `/authorize_interaction?uri=…`. [`Handover.svelte`](../web/src/read/Handover.svelte) finds the person or post
like the search does and replaces itself with that page. It never follows, likes or answers. Whoever arrives does that
there.

A visitor signs in first. Until then no request carries the address, so a crafted link makes Fedis ask nobody.

## Hashtags

[`Hashtag.svelte`](../web/src/read/Hashtag.svelte) shows the public posts with a hashtag to everybody. Members with `manage_follows` can
follow it and undo that. The choice shows at once. If an answer is lost, the page
reads the [state](timelines.md#one-hashtag-in-m12-16) again.

## Public posts and lists

[`Public.svelte`](../web/src/read/Public.svelte) shows the public posts of this server and of all known servers to
everybody. The empty search and the front door lead there. No event announces these posts. "Refresh"
begins again with the newest ones. Members also see every minute how many are waiting, as on
other pages. [The server](timelines.md#public-and-profile-reads) leaves out limited people, unless
one follows them, and whoever is blocked.

[`Lists.svelte`](../web/src/read/Lists.svelte) names all lists by title. [`List.svelte`](../web/src/read/List.svelte)
shows the posts of one or the people on it, and
[`lists.ts`](../web/src/api/lists.ts) sends the requests.

- A new list opens with its people, because it has no posts yet. The field there finds
  [people one follows](timelines.md#account-lists-in-m6-06). Nobody else can be on a list. For each of them
  one request tells whether they are on it, because they can stand on a page that is not loaded.
- Whoever is taken off stays in place with "Add", as on the other
  [lists of people](#following-muting-and-blocking).
- "Choose lists" in the menu of a followed person opens a box for each list. Every choice counts
  at once, and a box shows only what Fedis has confirmed.
- After each change `Live.related` lets all pages and tabs read again, because home and
  the list gain or lose posts.
- A list can end while it is open. The tabs of the same browser learn it at once, other devices with
  the next event or within a minute. The page then says that the list is gone and leads to the others.
- If the answer to a deletion is lost, the page reads the list again before it reports a failure.

## Editing the profile

`/settings/profile` has four sections with a button each. The profile and the rules for finding and following belong to
everybody who acts for it, the defaults for new posts and the order of home only to the member. Each section says so.
[`ProfileEditor.svelte`](../web/src/account/ProfileEditor.svelte) shows them and
[`editor.svelte.ts`](../web/src/account/editor.svelte.ts) decides what is sent.

- Send only what somebody has changed. Everything else stays as others have left it.
- Read the profile again before each save. If a colleague has changed the same text or image since, name it and send
  nothing. A second press replaces that version, or somebody takes it over. Each change remembers what stood there when
  it began, because saving another section also brings news. A text that somebody has typed and taken back is no change. PATCH takes no expected version, so a change in
  the moment between both requests still goes unnoticed. All fields count as one value.
- After a lost answer the own texts are already there and count as saved. An unknown image is then probably the own one,
  so it is sent again without a question.
- Keep all input after a failure, but only as long as the page is open.
- An image takes effect with the profile. New ones go with the texts in one request, a removal follows on its own. If that
  fails, only the removal is still open.
- The browser cuts a square of up to 400 × 400 pixels or a header of up to 1500 × 500, the sizes of Mastodon v5.0.4, from a copy
  with at most the pixels that Fedis accepts. What leaves the device has no metadata and never more pixels than its original.
- Whoever may not edit the profile sees its preview and the rules, and still chooses the own defaults.
- Every answer replaces the credentials in the [connection](../web/src/api/connection.svelte.ts). An empty draft that
  began with other defaults begins again.

A member can set back the language and who can quote. The audience has no such value, because without one the
[lock decides](authentication.md#authorized-identity).

## Keeping the place

Reading must not jump. New posts wait behind a control that says how many
there are. Reserve space for images from their reported dimensions. Keep
at most 400 posts per list and drop those farthest away.

[`Posts.svelte`](../web/src/read/Posts.svelte) shows any list of posts and
[`Feed`](../web/src/read/feed.svelte.ts) loads it. A page needs only a function
for the newest posts and a text for an empty list. With a `Kind` and a `row` the same
list holds something else, such as the entries of the inbox.

- A list is a run of adjacent pages without a gap. Only the server's links
  decide the order, so the saved home order applies. Whole pages leave at the
  far end and return through the links of their neighbors.
- The list remembers which posts are on screen and how far each is from the
  upper edge, beginning with the post that has the focus. After any change the
  first one that still exists returns there before the browser paints. This
  covers new pages, edits, deletions, fonts, another width and a post that
  covered the list on a phone.
- The browser's own scroll anchoring is off, so all engines behave alike. An
  empty area as high as the screen follows each open end. Without it a page
  could be too short for a post to reach its place.
- The [history entry](../web/src/shell/memory.ts) keeps these posts, the address
  of their page, the newest post on offer and the reader's account ID. Back,
  forward and reload start there. Another profile starts at the top. The router
  saves all this 100 ms after the last scroll or change of focus, because browsers
  limit how often a page may do so. It never waits for `pagehide`. Firefox forgets
  such a change on reload, and WebKit applies it to the entry it goes back to.
- The newest page has no address that lasts, only its neighbor below knows one.
  A list therefore loads two pages at once. Without a second page it looks for the
  post in up to ten pages from the top.
- A list left at its top without the focus on a post remembers nothing and begins
  with the newest posts. So does "Home" when home is already open, and the name
  of a person whose profile is open.
- Home counts newer posts as soon as Fedis [announces](#live-updates) one. Every
  list of a member looks for them once a minute. After 60 it says "60+". If the
  newest post on offer is deleted, the ones above it keep waiting.
- A page without links ends a list, a short one does not. An empty 206 is asked
  for again up to three times, then a button offers another attempt.
- An empty page with links leads on. Fedis has then searched up to 60 activities on
  another server or checked some [20,000 posts](timelines.md#windows-in-m11-12d) that
  do not belong in the list. The list ends after five such pages in a row, so nobody
  makes Fedis read the whole history of somebody who only replies.

[`Conversation.svelte`](../web/src/read/Conversation.svelte) keeps its place by
the same rules, in the second pane or in the window.

- A post in a list has a **View conversation** link next to its time.
  The author's name and picture open their profile.
- The chosen post appears first. A post from a list is there at once. Whatever
  surrounds it follows, because the
  [search for remote replies](federation.md#remote-profile-views) can take six
  seconds. Neither the post nor the focus moves then. Below a parent the page
  is always long enough for that.
- The history entry remembers the posts on screen. Back, forward and reload
  return there.
- A boost leads to the conversation of its original.
- The server ends a branch after 16 levels and a conversation after 64 replies.
  `replies_count` counts every public reply, so the page knows which branches
  continue and links to them. It cannot tell how many replies are hidden.
- The page never mentions a parent out of reach. Fedis names none, whether it is
  deleted or hidden.

[`Profile.svelte`](../web/src/read/Profile.svelte) shows its posts with
`Posts.svelte` as well. That list scrolls with the second pane or the window.
The history entry keeps its place as `detail`, next to the one of the list
beside it.

- Somebody known from a post appears at once. Fedis is still asked who has the
  handle and whether the reader may see them. Posts wait for that answer.
- The [lookup](federation.md#remote-profile-views) uses cached data and sends no
  bio. The profile read by ID follows and may ask the person's own server, so
  both run beside the posts.
- Bio and fields come without links. A field that is nothing but an address
  becomes one.

[`moving.ts`](../web/src/shell/moving.ts) moves the focus with `j` and `k`. It
finds the posts of any page as `[data-id] > article`, so a new list needs only
this markup. Quoted posts lack it. An entry of the inbox contains its post, so the keys
reach the actions of that post. Without one `data-open` marks the link for `o`.

- The keys work in the pane with the focus, otherwise in the detail or the list.
  They continue from the post with the focus. If it is off screen or there is none,
  they begin with the first post whose beginning is on screen.
- A post that is not completely in sight moves to the upper edge. Its
  `scroll-margin` and the `scroll-padding` around it leave space for whatever
  covers the edges. All other posts get the focus without moving the page.
- A deleted post takes the focus along, but not its place. The next key goes to
  one of its neighbors.
- `o` opens the post around the focus. Enter does so only on the post itself,
  because inside it belongs to links and buttons.

We do not use `content-visibility`. Its [estimated heights](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Properties/content-visibility)
would move the page, and 400 posts do not need it.

## Live updates

[`Live`](../web/src/api/live.svelte.ts) opens one
[WebSocket](streaming.md#websockets-in-m6-11) per visible tab and passes the
bearer as its subprotocol. The address asks for `user`, so Fedis has subscribed
the connection before it accepts it. Visitors have no stream.

- **Edits and deletions** go into the store at once and thus apply on every page.
- **An accepted person** makes [all pages read again](#people-who-wait).
- **New posts and notifications** only cause a request, for the list and for the unread
  number. The server's links keep deciding the order of a list and the server counts. One request
  covers everything that arrives within a short time. It waits 0.25 to 1.25 seconds
  at random, so the followers of a popular person do not all ask at once. The first
  connection causes one as well, because posts can arrive between the list and it.
- **The page of a list** subscribes to that list on the same connection and leaves it with the page.
  Fedis ends a connection that follows a list [without access](streaming.md#home-and-list-routing-in-m6-10).
  So the page reads the list first and calls `hear`, after each gap again. New posts then only
  concern the pages of the same list, and those of `user` only the others.
- **Every minute** each page reads what it has on screen again, with or without a
  connection. Fedis [announces](streaming.md#deletions-in-m11-14a) edits and
  deletions of posts that belong in home, and deletions also to the people a
  post was addressed to. It never announces that access has ended, or what
  happens to other posts in a conversation or profile.
- **After a gap** Fedis [replays nothing](streaming.md#recovering-from-a-gap). A list
  then keeps only the pages on screen and reads them again. The others return
  through the links of their neighbors. Conversations, profiles and the unread
  count are read again as well. A page whose request fails tries again a minute
  later.

A page registers with `getLive()?.follow(…)`. Its `refresh` learns whether there
was a gap.

| Situation | Behavior |
| --- | --- |
| Connection lost or refused | Next attempt after a random part of one second. That limit doubles with each failure up to one minute. A connection that has held for ten seconds starts over. |
| Attempt after a failure | Begins with the unread count. A socket never says why it was refused, but this request renews a bearer that has ended and notices if the whole sign-in has. If the count fails or takes longer than five seconds, the client connects without it. |
| No answer to the handshake | Given up after 20 seconds |
| Tab hidden | Closed after five minutes and opened when the tab returns. A tab that opens in the background waits. |
| Computer asleep | A timer that is 20 seconds late gives it away. The old connection is then replaced without waiting for its end. |
| Network back or tab shown during a pause | Next attempt at once |
| No connection for 15 seconds | One notice, which goes as soon as the connection is back |

## Untrusted content

Treat names, posts, reports and links from anywhere as hostile input.

- Parse HTML in an inert document. Copy only paragraphs, line breaks,
  links, lists, quotes, code and emphasis into new elements. Keep no
  attribute except an `http` or `https` link target. Quotes and lists nest
  at most four deep and text survives any depth.
- Find plain-text HTTP and HTTPS addresses in posts outside anchors and code,
  using the same address rules as instance text. The browser builds the links
  locally.
- Never use [`{@html}`](https://svelte.dev/docs/svelte/@html).
  [Trusted Types](https://developer.mozilla.org/en-US/docs/Web/API/Trusted_Types_API)
  leave two ways to create HTML, Svelte's own templates and this parser.
  The third policy only covers the service worker.
- Show full handles and the host of each outside link. Isolate the text
  direction of names. Send no referrer to other sites.
- Take the names of mentioned people from Fedis and never from the text of
  a link. A link whose text is its own address needs no further host. We show
  that address shortened and in ASCII, which exposes foreign letters.
- Open people, hashtags and posts here if the post or the store knows their
  address. The store trusts the `url` of an entity only on the server of its
  `uri`. Otherwise an author could claim the address of a news article.
- Public and unlisted files load as ordinary images. Files of restricted
  posts need the bearer. Fetch those, show them from memory and release
  them when they leave the page.

[`content.ts`](../web/src/read/content.ts) rebuilds the HTML and
[`links.ts`](../web/src/read/links.ts) decides where links lead. Chromium and
WebKit report a policy violation for each `style` attribute they parse, even in
an inert document. The `fedis-html` policy therefore writes its first letter
as a character reference. Text and link targets read the same as before, but
no attribute has that name any more.

[`File.svelte`](../web/src/read/File.svelte) gives an element the address of a
file and releases copies in memory. A sign-out rebuilds all pages and thus
releases every copy. Fedis names no type for remote files. The client shows their
preview as an image. If that or the full-size view fails, it fetches the file and
reads the type that Fedis has verified. Sound gets a player, anything else a
download. Browsers disagree on whether such a file fails in an `audio` element.

## Attachments

Convert still images in the browser to JPEG, or to PNG if they are
transparent, within the published [limits](media.md#initial-v2-upload-limits).
Members can then send any format their browser can decode, uploads shrink
and the location stored in a photo never leaves the device. Pass animated
GIF and WAV files through unchanged. Refuse other video with an
explanation, because Fedis stores only [short raw clips](media.md#video-and-animation-processing)
that browsers cannot play.

[`convert.ts`](../web/src/write/convert.ts) decides from the content what a file is
and converts it. [`files.svelte.ts`](../web/src/write/files.svelte.ts) takes it to Fedis
as part of the [draft](#unsent-texts).

- Files come from the picker, the clipboard or a drop anywhere on the page. If the
  clipboard also holds formatted text, the text counts, because office programs add a
  picture of whatever they copy.
- Check number, combination, size and length before anything is sent, for an animation
  also its frames. Only Fedis decodes animations and sound, so it can still refuse one.
- Whoever adds a file before the limits have arrived cannot post without it. If the draft
  is discarded or replaced in the meantime, the file goes with it.
- Convert one photo after the other, and upload one file after the other. Fedis accepts
  [four transfers](media.md#initial-v2-upload-limits) at once from all of its members.
- Uploads go on if somebody leaves the page, but never as another profile. Removing a
  file retires its draft. Once everything has left, the client waits for the answer
  first, because only that names the draft.
- A reload keeps the files that have arrived, with their order and descriptions. All
  others stay in the list by name and have to be added again.
- Descriptions go with the post as `media_attributes`. A published file belongs to its
  post for good. If Fedis has published an earlier version of a draft, the client
  uploads the copies that it still has once more.
- A browser with strict protection against tracking returns noise instead of an image.
  The client notices that with one known color and refuses the image. It never sends
  the original instead, which could contain the location.

An image shrinks in two steps, because all three engines skip pixels otherwise. The table
shows the memory at its peak, in MiB beyond an open page, while four rotated photos with 48
megapixels are converted. The client uses a bitmap everywhere except in WebKit and closes it
at once. In WebKit it waits half a second between two images.

| Engine | Four images of elements | Four bitmaps | In the client |
| --- | --- | --- | --- |
| Chromium 161 | 552 | 348 | 312 |
| Firefox 162 | 972 | 337 | 342 |
| WebKit 27.2 | 501, or 365 with the pause | 924 | 272 |

Each photo keeps the page busy for about 0.5 to 0.8 seconds on a desktop computer. Take a
worker for that if it turns out to disturb people who are writing.

## Budgets

[M11-15](tasks/m11.md#m11-15) measured reading on 2026-12-24 and [M12-18](tasks/m12.md#m12-18)
the client with writing on 2026-12-26. The limits stay for the
[account pages](tasks/m13.md) and the [staff workspace](staff-workspace.md).

| Measure | Limit | Reading | With writing |
| --- | --- | --- | --- |
| Script and styles before the first post of a signed-in member | 80 KiB with Brotli | 50.0 KiB | 68.1 KiB |
| Each further area, loaded on demand | 60 KiB with Brotli | 5.0 KiB at most | 23.1 KiB at most |
| Cold start to the first post in Chromium with fourfold CPU slowdown, 1.6 Mbit/s and 150 ms round trips | 2.5 s | 1.3 to 1.6 s | 1.7 s |
| API round trips in sequence before the first post | 2 | 2 | 2 |
| [Response](https://web.dev/articles/inp) to a tap or key, in Chromium with fourfold CPU slowdown | 200 ms | 112 ms at most | 128 ms at most |
| Layout shift from images with known dimensions | None | None | None |
| Script memory after reading 5,000 posts instead of 400 | 2 MiB more | 1.1 MiB more | 1.0 MiB more |

[`web/budget.ts`](../web/budget.ts) checks the first two rows in every build.
The start is `index.html` and home with their static imports. Any other area is
a dynamic import with whatever it adds to the start. A build above a limit
writes no files. In Chromium the [drill](#checks) measures all others. The live
connection opens beside the two round trips. A list of 400 posts holds 25 MiB of
script memory, 9 MiB more than before each post had its buttons. The response is the longest of a whole story, from the first page to
the last, and of a list with 400 posts. Firefox needed up to 104 ms and WebKit up to
104 ms without a slowdown.

WebKit's first visit does not count. The browsers have no graphics card, so
[Mesa](https://docs.mesa3d.org/drivers/llvmpipe.html) compiles a program for each new kind of drawing and keeps it in
`~/.cache/mesa_shader_cache`. A new container has none, so the first frame in which a dialog fades in takes
about 600 ms. The script of the client needs 1 or 2 ms of that. Without this folder every fresh browser
was as slow, and with nothing but this folder none was. The release of the Enter key often falls into that
frame, a tap ends before it, so only the story by keyboard was late. Its later visits open the same dialog and
all of them count.

## Checks

These commands exist from [M11-01](tasks/m11.md#m11-01) and
[M11-04](tasks/m11.md#m11-04) on. Run them from the repository root.

```sh
npm --prefix web ci
npm --prefix web run check
npm --prefix web test
npm --prefix web run build
uv run --with playwright tests/web.py fedis:local
```

`check` covers types, Svelte diagnostics, lint rules and formatting.
`build` fails above the size budget. [`tests/web.py`](../tests/web.py) extends
the [release drill](administration.md#release-drill) with a disposable
instance, loopback HTTPS and synthetic people. It fails on a policy
violation, an uncaught error, a request to another origin or a finding of
[axe](https://github.com/dequelabs/axe-core), which comes with the packages.

The drill visits Chromium, Firefox and WebKit in turn. In each it rehearses
every part of the client, writes, edits and deletes posts, votes, likes, boosts
and saves, adds files, answers others, reads the inbox, decides who gets through, follows, mutes and blocks
people, reports them, sorts them into lists, edits a profile, manages sign-in and access, changes a team, receives alerts, hands a team over, edits the settings of the instance, works through the cases of the queue, answers appeals and then tells one story twice, by keyboard alone and in German at
the width of a phone. A visitor follows a
shared link, signs in, reads for the team and loses access while reading. Each part begins with an empty database.
Most tasks need [only some parts](tasks/README.md#how-much-to-check).
Repeat `--part` with the names of the parts to run a selection.
Name one engine after the image to run only that. `--story` runs the two client
stories and the moderation rehearsal. Virtual
passkeys exist only in Chromium, so only there the drill adds passkeys, passwords and security
keys and completes a recovery. There it also tries every permission of each role with and without an exception and compares the words of the page with the answers of the API. The others sign in with a password and an authenticator app. All engines run in Playwright's container image, which
the first run downloads (2.5 GB). The container has no network. A gateway
leads to the instance and reports every other destination.

Two parts need alerts and bring a push service for Firefox. Only these allow the worker, because
Playwright cannot replace answers behind one. The second one, "team changes hands", is a story about
[a shared profile](compatibility.md#m13-08-a-team-changes-hands). After each step it compares what
everybody can read, write and receive with the [role defaults](accounts.md#role-defaults), in the client and
through the API.

The [moderation story](staff-workspace.md#a-case-through-a-v504-client) runs
on its own with fresh data for each layout and engine. Both layouts measure
the time from opening a case in the queue with Enter to the announced
decision and closure. An isolated ActivityPub actor signs its own Flag and
reads Fedis's Notes with the same key. An independent REST client runs the
common admin steps on another disposable instance.

```sh
uv run --with playwright tests/web.py fedis:local \
  --part 'case by keyboard' --part 'case at phone width' --part 'case via REST'
```

This tells [a whole day](compatibility.md#m12-18-a-day-with-a-peer-and-elk) with a second server:

```sh
bash docs/experiments/mastodon-pair.sh day path/to/elk
```

It needs the client's packages, the prerequisites of the [pair check](compatibility.md#two-server-scenario) and a
[built checkout of Elk](administration.md#elk-browser-drill). Fedis runs as a test build here, because a
released one never reaches a private peer. [`tests/day.py`](../tests/day.py) then tells the same story in each engine at the
same time, with people of its own. A run takes about four minutes. Name engines at the end to run only those.

```sh
uv run --with playwright tests/web.py fedis:local --dev
```

This keeps an instance running and opens `/usr/bin/chromium`, signed in as
Alex. Client addresses come from Vite, everything else from Fedis. A
changed component appears at once. The page keeps its policy except for
inline styles, which Vite needs, and findings appear in the terminal. Any
other browser can use the printed proxy. Close the page or press Ctrl+C
to remove everything.

Install packages from the lockfile without running their scripts. Keep
bearers, cookies and proofs out of logs, traces and screenshots.

## Left out

| Omission | Reason |
| --- | --- |
| Trends, follow suggestions and a people directory | Nothing here competes for attention. |
| Multiple columns, extra themes and layout options | One good layout beats a preference page. |
| Counts of likes and boosts in lists | They appear in the opened conversation. |
| Keyword filters | They must apply to feeds, notifications and streams alike. This needs its own backend milestone. |
| A list of private conversations | Private mentions arrive in the inbox and open as conversations. |
| Custom emoji | Fedis has no emoji catalog. Shortcodes stay readable text. |
| Playable video, translation, scheduled and pinned posts, blocking a whole server for yourself | The backend does not support them yet. |
| Export, moving and deletion of an account | They need decisions about federation first. |
