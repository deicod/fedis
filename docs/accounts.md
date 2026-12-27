# Users, accounts and team access

## Decision

One user can manage several accounts. Several users can manage the same
account, each with a separate login. Each membership has one role and can
have individual permissions. Personal and team accounts use the same model.
The [authentication proposal](authentication.md) explains how a user signs
in and grants an app access to one selected profile.

```text
users                  account_memberships                  accounts
Alex  ───────────────────── owner ─────────────────────────── @alex
Alex  ───────────────────── owner ────────────────────────┐
Sam   ───────────────────── manager ──────────────────────┼── @project
Jo    ───────────────────── editor ───────────────────────┘
```

| Concept | Responsibility |
| --- | --- |
| User | Login email, authentication methods, recovery and login sessions |
| Membership | One user's authority to act for one account |
| Account | Profile, posts, follows, blocks, bookmarks, notifications and posting defaults |

The [ActivityPub actor](https://www.w3.org/TR/activitypub/#actor-objects)
represents the account. Its unique, stable URI stays on the account through
membership changes. When Jo posts as `@project`, clients and peers see
`@project` as the author. A private audit record can identify Jo as the
initiator without exposing the team roster.

## Memberships

Use an [identity key](identifiers.md) for each membership. Allow only one
current membership per user and account. The following sketch uses the
M3 roles.

```sql
CREATE TABLE account_memberships (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    account_id bigint NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
    user_id bigint NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    role text NOT NULL CHECK (role IN ('owner', 'manager', 'editor')),
    UNIQUE (account_id, user_id)
);

CREATE INDEX memberships_by_user ON account_memberships (user_id);
```

Only user-managed local accounts accept memberships. Remote accounts and
the instance actor have none. A locally managed bot can have members.
A composite foreign key enforces the local account kind. Foreign keys alone
cannot ensure that an owner remains.

### Provisioning synthetic profiles

Call `database::accounts::provision` on a dedicated, autocommitting
operator connection. Use a lowercase ASCII mailbox such as `alex@one.test`
and a handle of 1–30 lowercase ASCII letters, digits or underscores.
The database reserves `https://<stored-domain>/users/<handle>` using its
clock. Only a fresh reservation can create a profile. Its pending owner
receives the [handoff](authentication.md#signing-in-and-recovering-access)
through the operator. Keep the returned secret out of logs.

`fedis.active_memberships(user_id)` lists membership IDs, account IDs,
usernames and roles for an active login on unsuspended profiles. The
runtime must take the ID from authenticated state. Listing profiles
does not authorize an action.

## Role defaults

**M3 decision.** Use this closed list. Additional actions require a
separate decision. These defaults define permissions as features arrive.

| Role | Default permissions |
| --- | --- |
| Editor | Upload media and publish or edit public and unlisted posts |
| Manager | Editor actions plus profile changes, follows, blocks and mutes, local reports (`submit_reports`), notification policies and requests (`manage_notifications`), boosts, favourites and bookmarks (`manage_interactions`), reading followers-only posts and reading or sending private correspondence |
| Owner | Manager actions plus invitations, membership changes, ownership transfer and account deletion |

## Individual permissions

Owners can set exceptions for other members. Members cannot grant themselves
additional rights. Each action can inherit the role default, be explicitly
allowed or be explicitly denied. Store one row per exception. Deleting a row
restores inheritance.

[Migration 0009](../migrations/0009_membership_permissions.sql) stores
exceptions by membership and action. The service can only read the inputs
through `fedis.permission_inputs`. Call
[`database::permissions::allows`](../src/database/permissions.rs) with the
authenticated user and membership IDs, the target account ID and the
action. Missing or inactive memberships deny access. An explicit denial
can restrict an owner, but an allow cannot give another role owner powers.
Owners change exceptions with [`POST /team`](#m13-05-team-access).

[Migration 0025](../migrations/0025_relationship_withdrawal.sql) checks
`manage_follows` inside the write using `permission_inputs` while holding
the grant and membership locks. Follow commands require a user bearer
with `write:follows`, `write` or `follow`.

- `POST /api/v1/accounts/:id/follow` creates a pending row for a locked
  profile and an active row otherwise. Profiles default to unlocked.
  Readers must require `local_follows.active` for follower access.
  `notify=true` asks for [alerts](notifications.md#account-inbox-in-m8-07) about new posts and
  `notify=false` ends them, in the query, a form or JSON. Without it the earlier choice stays.
  A pending request keeps it until the approval.
- `POST /api/v1/accounts/:id/unfollow` cancels a pending request or removes
  an active follow. It leaves the reverse direction alone.
- `POST /api/v1/follow_requests/:id/authorize` activates a pending request
  from that account. The corresponding `/reject` removes only a pending request.
- `POST /api/v1/accounts/:id/remove_from_followers` ends an active follow by that
  account. It leaves a pending request to `/reject`.

`GET /api/v1/follow_requests` requires `manage_follows` and a user
token with `read:follows`, `read` or `follow`. [Migration 0112](../migrations/0112_follow_requests.sql)
pages pending local and imported follows for the token's profile, independently
of [notification filters](notifications.md#request-handling-in-m8-08).
Follow the `Link` header for older or newer accounts (default 20, maximum 40).
A replacement gets a new page key. The account ID identifies the requester
and the page key is only a cursor. Neither identifies a request generation.

Fedis assigns a generation per directed account pair. Retries reuse it.
Withdrawal preserves the counter so that delayed decisions cannot apply to
a replacement request. The requester sees the decimal string `request_id`
while pending. The recipient uses `GET /api/v1/follow_requests/:id` with
the same permission and scopes to see `requested_by_id`, then includes
that value as `?request_id=2` on authorize or reject. An omitted ID refers
to generation 1 only. A stale decision returns 404. This extension means
clients using only the account ID cannot decide replacement requests.

`POST /api/v1/accounts/:id/block` requires `manage_blocks` and a user
token with `write:blocks`, `write` or `follow`. It records the directional
block in `local_blocks` and clears both directions of pending and active
follows. A block in either direction prevents following and approval.
`POST /api/v1/accounts/:id/unblock` needs the same rights and removes only the block of the
acting profile. Both follows stay ended, and an old request ID remains stale.
All operations serialize on the unordered account pair before checking
current relationships at PostgreSQL read committed isolation.

Each command returns the complete relationship as `GET /api/v1/accounts/relationships` does.
All but `mute` and `unmute` add `request_id` and `requested_by_id`. `fedis.relationship` in
[migration 0149](../migrations/0149_relationships.sql) builds it for both. Repeating `unblock`
or `remove_from_followers` changes nothing and returns 200. Both also work for a suspended
profile, because they only take back an own decision.

`POST /api/v1/accounts/:id/mute` and `/unmute` need `manage_blocks` and a user token with
`write:mutes`, `write` or `follow`. A mute hides somebody from the whole team without telling
them. [Timelines](timelines.md#mutes-in-m12-12) and [alerts](notifications.md#mutes-in-m12-12)
say what that covers. Profiles and single posts stay readable, and follows stay as they are.

- `duration` is the time in seconds. Zero or none at all means until `/unmute`.
- `notifications=false` hides the posts and lets the alerts through. Otherwise both go.
- Both come in the query, a form or JSON. A new command replaces both choices.

`fedis.mutes` in [migration 0151](../migrations/0151_mutes.sql) holds one row per pair. Everything
reads the view `active_mutes`, which leaves out what has run out. A mute therefore ends without a
job or a request, also on an open stream. The next command of the same profile deletes the old rows.

For example, Jo can edit the project profile while Sam can manage follows
without reading direct messages.

| Member | Base role | Action | Override | Result |
| --- | --- | --- | --- | --- |
| Jo | Editor | Publish a public post | Inherit | Allow |
| Jo | Editor | Edit profile | Allow | Allow |
| Jo | Editor | Read direct messages | Inherit | Deny |
| Sam | Manager | Read direct messages | Deny | Deny |
| Sam | Manager | Manage follows | Inherit | Allow |

Use a fixed list of actions in Rust. Reject unknown overrides and deny
unrecognized actions. Keep team management, ownership transfer and account
deletion exclusive to owners. Memberships grant no server administration
rights or access to another user's login credentials.

For each action, resolve the override first and fall back to the role default.
Then apply the account, login, resource and OAuth checks. All required checks
must pass. For example, an editor with `edit_profile` still needs a user token
whose scopes cover [`write:accounts`](https://docs.joinmastodon.org/methods/accounts/#update_credentials).
Permission on one profile never changes access to another.

Treat reading direct messages separately from reading followers-only posts.
Enforce the same rules on API responses, search, [notifications](notifications.md),
streaming and push previews. Show whether a change grants access to prior correspondence
before the owner confirms it.

### Lists of people

| Address | Permission | Scopes |
| --- | --- | --- |
| `GET /api/v1/accounts/:id/followers`, `/following` | `manage_follows` | `read:accounts`, `read` |
| `GET /api/v1/blocks` | `manage_blocks` | `read:blocks`, `read`, `follow` |
| `GET /api/v1/mutes` | `manage_blocks` | `read:mutes`, `read`, `follow` |

Followers and following belong to the profile of the token. For every other profile the answer
is an empty list, also for visitors, just as Mastodon answers for a profile that hides both.
An unknown profile, or one with a block in either direction, returns 404 like the profile itself.
A member without the permission gets 403.

The newest entry comes first, with the pages of `GET /api/v1/follow_requests`. A follower counts
from the approval, not from the request. The page key belongs to the entry and not to the
person, so a cursor still works after its entry is gone. The entries are public profiles.
Suspended people are missing, and they return with the end of the suspension. Mutes add
`mute_expires_at` to each profile. A changed mute keeps its place in the list.

## Ownership and access changes

- Create the account and its first owner in one transaction. Invitations
  confer no access until the intended user accepts. Recheck the invitation
  and the inviter's authority on acceptance. In M3 a freshly authenticated
  owner invites an existing active user as editor or manager through an
  in-session inbox. Bind the invitation to the issuing membership, recipient,
  profile and role. Expire after 24 hours. Require the authenticated recipient
  and recheck both active logins and current ownership before single-use
  acceptance. Cancel outstanding invitations on loss of inviting authority.
  Promotion to owner requires a separate freshly authenticated owner action.
- Serialize membership changes for one account at a time. At PostgreSQL
  [Read Committed](https://www.postgresql.org/docs/19/transaction-iso.html),
  [lock the account row](https://www.postgresql.org/docs/19/explicit-locking.html)
  with `SELECT ... FOR UPDATE`. In a subsequent statement, recheck the
  initiating user's authority and remaining owners. Reject removal,
  demotion or departure of the last owner. An owner with a disabled login, or
  one denied `invite`, `manage_memberships` or `transfer_ownership`, does not
  count as remaining. Promote the successor before demoting the
  previous owner in the same transaction.
- Clear previous overrides on a role change. Show the resulting permissions
  before saving. Apply changes and revoke grants and pending codes for the
  affected membership in one transaction. This applies to role changes,
  override changes and membership removal. Close its live streams and remove
  its push access.
  A returning member gets a new membership ID and authorizes apps again.
  Other memberships retain their grants.
- Disabling a login blocks all that user's memberships. Suspending an account
  blocks all members from acting as that account. Preserve the ability to
  lock a compromised login even if it is the only owner. Keep [staff
  permissions](moderation.md#who-can-act) independent of membership roles.
- Record who changed access, the affected account and user, the old and new
  roles and overrides, and the time. Keep that history independent of active
  membership rows.

### Changing a current membership

[Migration 0010](../migrations/0010_membership_changes.sql) exposes
`fedis.change_membership(proof_digest, account_id, target_membership_id, operation)`
to the runtime at Read Committed. For browser changes `fedis.team_change` creates
a single-use owner proof from the current session inside the transaction
that consumes it. Authentication must be less than five
minutes old after locking. Changes require `manage_memberships` and any
change involving ownership also requires `transfer_ownership`.

Use `editor`, `manager` or `owner` to change roles and `remove` to end
membership. A `transfer` promotes an active non-owner before moving the
initiator to manager. An active owner must remain. Owners with explicit
denials need another owner to change their role, since clearing their own
exceptions could elevate their access. Each changed membership gets a
private `membership_history` entry. Role changes discard outstanding proofs
and overrides. [Migration 0022](../migrations/0022_revocation.sql) revokes
that membership's pending codes and user tokens on role and override changes.
Override edits lock the membership before deleting grants. Removal cascades
through foreign keys. A request that read its authorization before commit
may finish. Subsequent requests read the new state on the primary.

### Disabling a login

Call `database::accounts::disable` on a dedicated operator connection at
Read Committed. `fedis.disable_user(user_id)` locks a pending or active
login, including a sole owner. It clears sessions, [browser
grants](authentication.md#m11-03-browser-grants), pending proofs, staged
factors, invitations in both directions, codes and user grants across
all profiles. It records the database login, user ID, previous state and
time in private `fedis.disablement_history` in the same transaction.
Memberships and enrolled factors remain in place. Staff can end only
[their own freeze](staff-workspace.md#lifting-a-restriction). Succession is outside M3.

### Team invitations

[Migration 0011](../migrations/0011_team_invitations.sql) exposes
`fedis.invite_member(proof_digest, profile, person, offer)` to owners with
the `invite` permission. One offer per recipient and account may be pending.
Expired offers disappear from `fedis.invitation_inbox(person)` and a new
offer replaces the expired row with a new ID. Losing ownership or invite
permission, suspending the account or disabling either login cancels the offer.

Use the authenticated user ID for `person` in the inbox and
`fedis.accept_invitation(person, invitation)`. Acceptance consumes the
offer and records the granting owner and new member in `membership_history`
with a null previous role.

### M13-05 team access

`POST /team` uses the [same protected JSON requests](authentication.md#m3-08-passkeys)
with a 2 KiB body limit. All IDs are decimal strings. The session supplies the
actor. `inbox` needs a signed-in session. Everything else, the roster included,
needs a complete login within the last five minutes.

| Action | Fields | Result |
| --- | --- | --- |
| `inbox` | Optional `after` invitation ID | Up to 100 offers in ascending ID order, each with `profile`, `username`, `role`, `permissions` and `expires_at` |
| `accept` | `invitation` | New `membership` ID |
| `list` | `profile` | The roster below, only for its owners |
| `invite` | `profile`, `handle`, `role` (`editor` or `manager`) | Offer `id` and its effect |
| `withdraw` | `profile`, `invitation` | Offer `id` |
| `change` | `profile`, `membership`, `operation` (`editor`, `manager`, `owner`, `transfer` or `remove`) | Membership `id` and effect |
| `exception` | `profile`, `membership`, `permission`, `setting` (`allow`, `deny` or `inherit`) | Membership `id` and effect |
| `leave` | `profile` | Own membership `id` and effect |

| Field of `list` | Content |
| --- | --- |
| `members` | `membership`, `role`, effective `permissions`, `exceptions` such as `{"read_direct":false}`, `invited_as`, `active` and `current`. The asking owner comes first, then the other owners. |
| `invitations` | `id`, `account`, `username`, `role` and `expires_at` of every open offer |
| `more` | Whether there are more than the 500 members or offers shown |

- **Effect.** `changes` lists each member whose role or exceptions change, with `role` and
  `permissions` as `before` and `after`. An offer has no `before`, a departure no `after`.
  `opens_private_messages` is true if somebody gains `read_direct`, because that includes all
  earlier messages. A manager gets it with the role, and a new role ends an exception that denied it.
- **Preview.** `invite`, `change`, `exception` and `leave` take `"preview":true`. Fedis then makes the
  change, answers and undoes it. The answer holds for that moment, since another owner may
  change the same member before the confirmation. The answer to the change tells what it did.
- **Handles.** `@jo`, `jo` and `jo@one.test` name the login that alone owns the local profile Jo. The
  roster shows this profile as `invited_as` for good, even if Jo gives it away later. It shows no user
  ID, address or other profile. Whoever set the team up, or joined before migration 0160, has null.
- **Who counts.** `active` is false while a login is disabled. Its `permissions` are those it would have.
- **Exceptions.** Owners set them for others, never for themselves. An exception for another owner also
  requires `transfer_ownership`. The four powers of an owner accept one only on an owner. Setting the
  same exception again changes nothing and ends no grant.
- **Leaving.** Every member can leave, whatever the exceptions say, except the last owner.

| Status | Meaning |
| --- | --- |
| 403 | No login, an old one, a malformed request or no right to do this. A stranger, a member who is no owner, a suspended profile and an unknown one look the same. |
| 404 | The member or offer is not part of this team or is gone. For `invite`, nobody can be invited by this handle. |
| 409 | The last owner would go, the member has that role already, the successor's login is disabled, or the roster already shows this handle |
| 422 | No such permission, or this role cannot have an exception for it |
| 503 | Try again |

For `invite`, 404 has one meaning for an unknown or remote handle, a shared or suspended profile, a disabled
login and a person who is known to the team by another profile. The owner learns none of these.

[Migration 0160](../migrations/0160_team.sql) keeps these rules in `fedis.team_roster` and
`fedis.team_change`. Every change locks the profile first. A request that uses a right either finishes
before the change or is refused after it. `membership_history` records the actor, the person and both sides
of each role and exception. `tests/browser/team.rs` covers the examples above, the refusals, the races in
both orders and what a change ends. The page for all this is `/settings/team` in the
[web client](web-client.md#working-as-a-team).

## What a Mastodon client sees

Mastodon v5.0.4 [links a user to one account](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/user.rb#L71)
and [derives the current account from that user](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/application_controller.rb#L121-L125).
Fedis can preserve one active account per authorization while supporting
several accounts per login.

1. During [OAuth authorization](https://docs.joinmastodon.org/methods/oauth/#authorize),
   show the account being authorized. Let the user choose when several are
   available. Honor requests for reauthentication.
2. Bind the authorization code and user token to the membership, client
   and granted [OAuth scopes](https://docs.joinmastodon.org/api/oauth-scopes/).
   Recheck the membership when exchanging a code. The user and account on
   a membership are immutable. App-only tokens have no acting account.
3. Check each request against the live membership, login and account state.
   [Limit token privileges](https://www.rfc-editor.org/rfc/rfc9700.html#section-2.3)
   to actions allowed by both the effective permissions and the granted
   scopes. A browser profile switch leaves existing tokens unchanged.
   Authorizing another profile creates a new grant.
4. [`verify_credentials`](https://docs.joinmastodon.org/methods/accounts/#verify_credentials)
   returns the token's account. A post made with that token uses the same
   author. Keep team roles private and separate from Mastodon server roles.

Map REST [`uri`](https://docs.joinmastodon.org/entities/Account/#uri) to
`actor_uri`. Keep the profile URL and [WebFinger](https://docs.joinmastodon.org/spec/webfinger/)
handle separate. Resolve a remote handle to its actor URI before matching
the account. A change of handle alone must never transfer account history.

## Verification

An isolated PostgreSQL 19 test exercised a membership operation and simulated
grants. Of two concurrent owner departures, the first succeeded and the
second was rejected. Duplicate memberships, editor self-promotion and
membership on remote or instance accounts were rejected. A role change
revoked only the affected grants. Leaving and rejoining restored no old grants.

Using the tables above and simulated scope checks, an editor could edit one
profile without reading direct messages or gaining access to edit a second
profile. A manager could lose direct message access and keep follow management.
Resetting the exception restored the role default after reauthorization.

End-to-end tests still need to cover simultaneous authorizations for private
and shared profiles, revocation during an active stream, private content
filtering and correct author attribution on a federated post.
