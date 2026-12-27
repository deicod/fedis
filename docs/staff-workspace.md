# Staff workspace

## Decision

Staff work in the [web client](web-client.md) under `/admin`. Reports and
appeals wait in **one queue**. A case fits on one page and every decision
says what it will do before anyone takes it.

Follow the Mastodon v5.0.4 admin API wherever the reference has a route,
so that existing moderation tools work with Fedis. The reference manages
appeals, audit logs, settings and rules only through server-rendered pages.
Add small Fedis extensions for these. The [moderation rules](moderation.md)
stay authoritative. This document adds the interface and the missing reads.

## Getting in

Staff rights belong to a person and one [designated profile](moderation.md#who-can-act).
The entry "Moderation" appears only for that profile. Opening it requires
a login from the last five minutes and yields a [staff bearer](web-client.md#signing-in)
for 30 minutes. The ordinary client bearer never carries admin scopes.
When the time is up, the open case and unsent text stay on the page until
the next login.

Return the v5.0.4 [role](https://docs.joinmastodon.org/entities/Role/) on
credential reads. Set a [permission bit](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/user_role.rb#L20-L44)
only for work Fedis supports.

| Fedis action | Permission bit |
| --- | --- |
| `read_report`, `assign_report`, `resolve_report`, `moderate_post` | `manage_reports` |
| `moderate_account`, `warn` | `manage_users` |
| `manage_domain` | `manage_federation` |
| `review_appeal` | `manage_appeals` |
| `read_audit` | `view_audit_log` |
| `manage_instance` | `manage_settings`, `manage_rules`, `manage_blocks` |

An instance administrator gets all of these bits. Never set
`administrator`, because clients would infer rights Fedis lacks. Staff
with [scoped grants](moderation.md#who-can-act) get the bit and see only
their targets.

| Appointment | `id` | `name` | `permissions` |
| --- | --- | --- | --- |
| None | `-99` | Empty | `0` |
| `instance_admin` | `1` | Administrator | `5876` |
| Scoped grants | `2` | Staff | The bits above |

`color` stays empty and `highlighted` false, because a profile shows nobody that
staff act for it. `collection_limit` is 0 without collections. In the reference
everybody also has `invite_users`. Fedis has no such invitations.

## Five places

| Place | Contents | Replaces in the reference |
| --- | --- | --- |
| Queue | Pending appeals and then open reports, both oldest first | Reports, appeals |
| People | Search, restrictions and past decisions | Accounts, strikes |
| Servers | [Domain rules](moderation.md#domain-rules) | Federation, domain blocks |
| Instance | Name, contact, rules, sign-up and blocked email domains | Settings, rules, email domain blocks |
| Log | Who decided what | Action logs |

The workspace opens on the queue. There is no dashboard. The number of
waiting cases and appeals next to "Queue" is the only figure on the page.

A place appears only with one of its permission bits. [`staff.ts`](../web/src/shell/staff.ts)
lists the places that exist, so the entry "Moderation" leads to the first of them.
It checks the [queue](#working-through-the-queue), [people](#looking-up-people),
[servers](#managing-servers), [instance](#instance-settings) and [log](#reading-the-log) in order.
[`Workspace.svelte`](../web/src/staff/Workspace.svelte) is the frame around every place.

## One case, one page

```text
┌ Queue 3 ─────────────┬ @bob@peer.test ───────────────────────────────────┐
│ Spam                 │ Reported by someone on this instance, 2 h ago     │
│ @bob@peer.test       │ "Sends the same link to everyone."                │
│ 2 h, 2 posts         │ Rule 3  No advertising                            │
│                      │                                                   │
│ Rule 1               │ ┌ Evidence ─────────────────────────────────────┐ │
│ @eve                 │ │ Buy now example.org/x        Quiet public     │ │
│ 5 h, you             │ └───────────────────────────────────────────────┘ │
│                      │ Earlier decisions  Limited in May, lifted in June │
│ Appeal               │                                                   │
│ @dave                │ ○ Close  ○ Remove posts  ● Limit  ○ Suspend       │
│ 1 day                │ Search and public feeds hide the profile.         │
│                      │ Followers keep seeing it.                         │
│                      │ [ Limit and close case ]                          │
└──────────────────────┴───────────────────────────────────────────────────┘
```

1. **Pick.** Opening a case shows its [current revision](moderation.md#case-review).
   Taking it assigns it to you.
2. **Read.** Public posts appear at once. Restricted or deleted evidence
   opens one item at a time because each look is recorded.
3. **Decide.** Selecting a decision shows its effect and the affected
   people. A second button takes it and closes the case. If only closing
   fails, the case stays open and names the decision already made.
4. **Continue.** The next case opens. If a colleague was faster, show the
   new state and keep what you typed.

| Decision | Effect as shown to staff |
| --- | --- |
| Close | The case closes. Nobody is notified. |
| Warn | The owners receive a notice naming the rules. |
| Remove posts | Nobody can read the post any more. |
| Cover media in posts | Images and videos in the post stay hidden until opened. |
| Cover all media | The same for all posts of the profile, also new ones. |
| Limit | Search and public feeds hide the profile. Followers keep seeing it. People must approve its new follows. |
| Suspend | The profile and its posts disappear. Its members can no longer use it. |
| Freeze login | This login ends everywhere. List every profile it acts for. |

Offer Warn and Freeze login only for local profiles. Staff can correct the
[category and rules](moderation.md#from-report-to-decision) of a case and
add a private note to a decision. Everything works from the keyboard.

### Working through the queue

`/admin/reports` shows the open cases, `/admin/reports?resolved=1` the closed ones and `/admin/reports/{id}` one case next to
the list. [`Cases`](../web/src/staff/cases.svelte.ts) holds what both show, so a step appears in both at once.

- The queue begins with the oldest case, the closed ones with the last. A page has up to 100 cases. The number next to "Queue" also
  counts the [appeals](#answering-an-appeal). It is exact as long as all of them fit and otherwise reads "100+".
- The list on screen is read again after a minute, but not in a hidden tab or behind a case on a phone. Every reading leaves
  its `list_reports` event. If the selected case leaves either list, the page reads that case again as well.
- An opened case is always read anew, and nothing of it is on screen before Fedis has recorded that. Taking it is not a condition for closing it.
- Restricted, deleted and suspended posts open one at a time below a sentence that says that Fedis records it. What has
  been opened leaves with the page. A public post that was edited after the report offers the reported version in the same way.
  A saved boost offers a separate recorded look at its original. The evidence response returns the original's ID as a decimal string.
- Every step sends the revision on screen. If a colleague was faster, nothing is sent again. The page shows the current state and
  says so. If only the own answer got lost, the case already is as it should be and the step counts as done.
- A correction asks again only if a colleague has corrected the same case meanwhile. "Close" waits until a correction is saved or
  cancelled, because the next case would replace it. While a save is in flight, the correction stays open.
- After closing, the next case opens, first the newer and then the older ones, without those that a colleague has taken. It takes the
  place of the closed one in the history, so a step back leads to the queue. A directly opened case first loads the waiting list if
  needed. The lookup reads farther if needed without keeping extra pages in the queue. "Undo" reopens the case and returns to it.
- When the bearer ends, queue, case and correction stay as they are. The queue says why it is no longer read and offers the login.
  A step on the case asks for it in a dialog and then goes on. A case that is opened after that shows nothing but the button.
- `j`, `k` and Enter work in the queue and between the reported posts as in every list.
- The reported posts do not come from the [store](web-client.md#requests-and-state). Staff also judge people whom their own profile has blocked.

### Deciding a case

Below the evidence stand earlier decisions about the profile and then the choice, with "Only close the case" selected. Selecting
another one shows its effect, who can appeal and a field for a private note. The button names both steps, such as
"Limit and close case". [`Deciding`](../web/src/staff/deciding.svelte.ts) holds the choice.

- The page reads the [account](#reading-accounts) after the case, which leaves its `read_account` event. Without `moderate_account`
  it offers only decisions about posts. Whether `moderate_post` or `warn` is missing shows only in a refusal, which the page explains.
- "Remove posts" and "Cover media in posts" list the reported posts, those that not everyone can read by their number. Boosts, posts
  already decided and those known to have no files are missing. Each post is a decision of its own.
- "Freeze a login" lists the logins by role and ID. For the chosen one the page names every profile it acts for. It reads each of
  them, which leaves an event for each. If the login has gained or lost a profile meanwhile, nothing happens and the new list appears.
- A decision counts only for the [state of the case](#deciding-because-of-a-case) on screen. If a colleague was faster, the page shows
  what they decided and keeps choice and note. If the queue has brought a newer revision, the page first reads the account again.
- After a lost answer the same request goes out again, and Fedis takes the decision once. If somebody chooses something else
  or only closes the case, the page first reads the case. If it has changed, the same request with the old revision only tells whether the
  decision has arrived. This also works for staff who can read no decisions.
- Decisions and closing send the revision that the earlier decisions on screen belong to, not a newer one from the queue. So
  nobody decides or closes past something that a colleague has decided meanwhile.
- If closing fails after the decision, or only some of several posts went through, the page names what counts and says that the case
  is still open. The next press does only what is left.
- After a decision the notice has no "Undo", because opening the case again would not take the decision back.
  "Everything about this profile" leads to the [page of the person](#looking-up-people), where staff lift one.

### Answering an appeal

Pending [appeals](moderation.md#appeal-inbox-and-review) stand before the cases, because somebody waits for an answer about themselves.
`/admin/appeals/{id}` shows one next to the queue, with the message, the decision, the reason that the affected person knows and, for a
frozen login, the profiles that it acts for. [`Appeals`](../web/src/staff/appeals.svelte.ts) holds them, `Appeal.svelte` is the page.

- `manage_reports` brings the cases and `manage_appeals` the appeals. The queue opens with one of both and asks only for that.
- "Approve" and "Reject" first ask. The question names what comes back and what doesn't, in the words of
  [lifting a decision](#looking-up-people). If the decision was lifted already, or another one of the same kind holds, it says that instead.
- Whoever has taken the decision reads that in the list, on the page and in the question. Fedis doesn't refuse the answer, because
  a small team may have nobody else.
- Only the first answer counts. Whoever is slower sees it. After a lost answer the same one goes out again and counts once.
- If a right for one of the profiles is gone, so is the appeal, also in the middle of the question.
- Answered appeals stand before the closed cases, the last ones first and 20 at a time. Nobody can answer one again. After a rejection
  staff can still [lift the decision](#lifting-a-restriction).
- A removed post itself is only among the evidence of its case. Without a case the page shows no more than its number.

### Looking up people

`/admin/accounts` shows profiles, the newest first and 40 at a time, `/admin/accounts/{id}` one of them next to the list.

- One field takes a name, `@alex` or a whole handle. A whole handle says where somebody is from, also against the filter. The filter
  knows this server, all others and one by its address. "Only restricted profiles" finds everybody whom a decision,
  a rule for the server, that server itself or a frozen login limits. The search is part of the address of the page. Nothing is searched
  while somebody types, because Fedis records every page.
- The profile shows decisions in force, logins by role and ID, its cases, and the lifted decisions with the warnings. If a rule or
  another server limits the profile, the page says that no decision here can end that. A login that was frozen through
  another profile is lifted there.
- Every decision in force has its own "Lift". The question before it names what comes back and what doesn't. If another decision of
  the same kind holds, it says instead that the restriction remains. Afterwards the page reads the profile again and says whether it
  is still limited for another reason. If a colleague was faster, or only the own answer got lost, it was lifted already.
- The removal of a post from another server has no "Lift", because it is final. A warning restricts nothing and has none either.
- Without a case staff decide about the profile, never about single posts. `Decide.svelte` is the same form as
  [for a case](#deciding-a-case), without its rules in the notice. [`Acting`](../web/src/staff/people.svelte.ts) sends the newest decision
  on the page along, so nobody [decides past a colleague](#deciding-without-a-case). After a lost answer it first reads the profile
  again. If the decision has arrived, that is all.
- A decision whose case is gone stays, and staff can lift it. Its link leaves when all cases of the profile are on the page.
- The menus of posts and profiles have "Show to staff" as long as [`Pass`](../web/src/api/pass.svelte.ts) holds a staff bearer that has not
  ended, and only with `manage_users`. A reload ends it as well. Your own posts and profile have no such menu.

## API contract

The table compares the [v5.0.4 routes](https://github.com/mastodon/mastodon/blob/v5.0.4/config/routes/api.rb#L262-L319)
with Fedis 0.6.2. All paths start with `/api/v1/admin` unless noted.

| Route | Fedis 0.6.2 | Target |
| --- | --- | --- |
| `GET /reports` | 404 | [Reference filters and pagination](#reading-cases), since [M14-05](tasks/m14.md#m14-05) |
| `GET /reports/:id` | Own shape with target and post IDs | [Reference entity plus Fedis fields](#reading-cases), since [M14-05](tasks/m14.md#m14-05) |
| `PUT /reports/:id` | 405 | [Change category and rules](#correcting-a-case), since [M14-05](tasks/m14.md#m14-05) |
| `POST /reports/:id/{assign_to_self,unassign,resolve,reopen}` | Works, short response | Full entity, since [M14-05](tasks/m14.md#m14-05) |
| `GET /accounts`, `GET /api/v2/admin/accounts`, `GET /accounts/:id` | 404 | [Reference filters and entity](#reading-accounts), since [M14-08](tasks/m14.md#m14-08) |
| `POST /accounts/:id/action` | Works, rejects reference fields such as `send_email_notification` | [Accept the reference request](#deciding-about-an-account), since [M14-08](tasks/m14.md#m14-08) |
| `POST /accounts/:id/{enable,unsensitive,unsilence,unsuspend}` | 404 | [Lift every active decision of that kind](#lifting-a-restriction), since [M14-08](tasks/m14.md#m14-08) |
| `/domain_blocks` | Works, pages by `max_id` only and rejects `limit` | [Reference pagination and fields](moderation.md#staff-api-and-enforcement), since [M14-13](tasks/m14.md#m14-13) |
| `/email_domain_blocks` | 404 | [List, create, show and delete](#email-domain-blocks), since [M14-14](tasks/m14.md#m14-14) |

Fedis extensions keep the same scopes, decimal string IDs and `Link` pages.

| Route | Purpose | Task |
| --- | --- | --- |
| `POST /statuses/:id/action` | [Remove a post or cover its media](#acting-on-one-post), using the reference's [action names](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/admin/moderation_action.rb#L4-L7) | since [M14-07](tasks/m14.md#m14-07) |
| `GET /appeals`, `POST /appeals/:id` | [List appeals, read and answer one](#reading-and-answering-appeals) | since [M14-11](tasks/m14.md#m14-11) |
| `GET /action_logs` | [Page through the audit trail](#reading-the-log) | since [M14-15](tasks/m14.md#m14-15) |
| `GET`, `PATCH /instance` and `/rules` | [Read and change the instance settings and rules](#reading-and-changing-the-settings) | [M14-02](tasks/m14.md#m14-02) |
| `GET /domain_blocks/preview` | [Rule lookup and suspension impact](#managing-servers) | since [M14-13](tasks/m14.md#m14-13) |

Accept the reference's admin scope for each new route when an app registers.
Clients that never send a [revision](moderation.md#case-review) keep working.
The workspace always sends it.

### A case through a v5.0.4 client

The [case rehearsal](web-client.md#checks) uses a separate REST client against
Fedis to check the requests available in the
[v5.0.4 admin routes](https://github.com/mastodon/mastodon/blob/v5.0.4/config/routes/api.rb#L262-L319).
Two local reports and one peer Flag produce three cases about the same
profile. The local entries identify this server and the Flag identifies
the peer's server. Both staff members can work the same queue.

| Step | Requests available in v5.0.4 | Fedis behavior |
| --- | --- | --- |
| Read and share the queue | `GET /reports`, `GET /reports/:id`, `POST /reports/:id/assign_to_self`, `POST /reports/:id/resolve` | Each response uses the anonymous report entity. A colleague appears as this server. |
| Remove a reported post | The reference handles this in its staff pages. | The Fedis workspace uses `POST /statuses/:id/action`. The REST client can close the case and the post stays visible. |
| Limit the profile | `GET /accounts/:id`, `POST /accounts/:id/action` with `type=silence`, `report_id` and `send_email_notification` | The response includes the decision ID. Fedis leaves the cases waiting for their individual `resolve` requests. The [reference action](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/admin/account_action.rb) resolves the open reports about the account itself. |
| Answer the owner's appeal | The reference handles this in its staff pages. `POST /accounts/:id/unsilence` lifts an account restriction. | The owner's mailed-code appeal stays pending in the REST rehearsal. The Fedis workspace uses `GET /appeals` and `POST /appeals/:id` to record its answer. |
| Restrict the peer server | `GET /domain_blocks`, `POST /domain_blocks`, `GET /domain_blocks/:id` | A `suspend` rule removes the peer's posts from local views and refuses a new signed Flag. |
| Change an instance rule and read the audit trail | The reference handles these in its staff pages. `GET /api/v1/instance/rules` is public. | The Fedis workspace uses `PATCH /rules/:id` and `GET /action_logs`. The current public rule changes and the case keeps its original wording. |

### Reading the log

`/admin/action_logs` opens Log with `view_audit_log` on the acting profile.
Filter by audit subject login, acting staff login, action or UTC date. The
form keeps its filters in the address and reads when submitted. Each row
names the action in a sentence. Case and profile IDs link to the corresponding
staff pages when the records still exist and that place is open to the reader.
The destination checks its own grants. Removed items keep their IDs. Login IDs
identify staff and operator events carry the label “An operator.” Use the
[separately controlled audit export](moderation.md#audit-recovery-drill) for full
records and evidence that survives a database owner.

`GET /api/v1/admin/action_logs` requires `admin:read:audit` or `admin:read`.
`target_user_id` filters by the stored audit subject, the user ID covered by
`read_audit`. For operations on profiles and cases this is often the reviewer.
`actor_user_id` filters by the acting user. `action` matches the exact event
kind, and `from` and `to` take an ISO date at midnight UTC or an RFC 3339
timestamp at up to microsecond precision. `from` includes its boundary and
`to` excludes it. A scoped auditor can request only an authorized subject
explicitly and gets only authorized subjects in an unfiltered list.

Results are a `no-store` JSON array, newest ID first. The default limit is 100
and the maximum is 200. Follow `Link` for older (`max_id`) and newer (`min_id`)
pages. `since_id` keeps an exclusive lower bound across pages. The links keep
the filters, and moving to older IDs skips new events appended above the
cursor. Grants and committed history are checked again on every page. An
inspection write failure returns 503. Each successful page, including an
empty page, records a `list_audit` event in the same transaction.

Each entry has decimal string `id`, `target_user_id`, optional `actor_user_id`,
`case_id`, `account_id` and `item_id`, plus `created_at`, `action`, `detail`,
`case_exists` and `account_exists`. `item_id` names an inspected event or post,
a moderated post or decision, an appeal, or a rule according to the kind.
`detail` carries a known moderation subtype or `add`, `change` or `remove`
for rules and blocks. Optional values are `null`. The route and page are
read-only.

### Managing servers

`/admin/domain_blocks` lists granted rules and searches by domain. A
lookup shows where the strongest level and any refusals of media and
reports come from, including inherited rules. Staff with exact grants
see only the sources they may inspect. A domain can be stored in its
ASCII form after someone enters its international spelling.

The editor explains each level, offers a field for each comment and
shows a count of existing local follows before switching to suspension.
The count is a snapshot of active relationships to the domain and its
subdomains. The workspace sends the displayed revision when saving
or lifting a rule. A refused save keeps the draft and lets staff reopen
the current rule. Before lifting a rule, the page explains that already
rejected deliveries and reports are lost and evicted media has to be
fetched again.

### Reading cases

[Migration 0165](../migrations/0165_report_pages.sql) and `src/statuses/reports.rs` serve
`GET /api/v1/admin/reports`. An instance administrator sees every case, anybody else those of the
accounts named in their `read_report` grants.

| Parameter | Meaning |
| --- | --- |
| `resolved`, `unresolved` | Closed cases, or both kinds with both parameters. Without either only open ones. |
| `target_account_id` | Cases about this account |
| `account_id` | Cases from this server with `-99`, or from another one with the ID of `account` below |
| `limit` | 100 by default and 200 at most. A higher number counts as 200. |
| `max_id`, `since_id`, `min_id` | As in every list. `min_id` starts with the oldest cases, `min_id=0` with the very first. |

`next` appears only behind a full page, as in the reference. A page is full with `limit` cases or with 400 posts,
where a long post counts as several. The first case always fits. Follow the link instead of counting cases.

| Field | Content |
| --- | --- |
| `account` | The server that has reported. This one has the ID `-99`, every other one a fixed negative number. Whoever signed a [`Flag`](moderation.md#federated-reports) is never named. |
| `target_account` | The reported account. A suspended one keeps its handle and loses name, text and images. Its `role` is always empty and does not tell that somebody is on the staff. |
| `assigned_account`, `action_taken_by_account` | Your own profile, or this server for a colleague |
| `statuses` | The selected posts as every visitor sees them now, newest first |
| `rules` | In the words that the case began with. `text` and `description` are the same. |
| `forwarded` | Whether the report was sent to the server of the account |
| `updated_at` | The last change, otherwise `created_at` |

These fields are additions of Fedis: `revision`, `assigned`, `assigned_to_self`, `target_id`, `priority_signals` and
`status_ids`. Compare `status_ids` with `statuses` to find posts that are restricted, deleted or by a suspended account.
Each of them needs a [recorded look](moderation.md#case-review).

Every page leaves one `list_reports` event with its filters and the IDs of its cases, also an empty one.

### Correcting a case

`PUT /api/v1/admin/reports/{id}` takes `category`, `rule_ids` or both as JSON or as a form. What is missing stays.
As in the reference only `violation` can have rules. Send an empty `rule_ids` along with any other category if the
case has some. In a form that is `rule_ids[]=`. Unknown rules, repeated ones and unknown fields return 422.
A retired rule is fine.

A rule that the case already names keeps its words. A new one brings its current text. Closed cases can be corrected too.
The current values are no change and keep the revision, but the answer shows the case and therefore
leaves an `update_report` event as well.

### Reading accounts

[Migration 0167](../migrations/0167_staff_accounts.sql) and `src/statuses/accounts.rs` serve both lists and the single
account. All of them need `moderate_account` and the scope `admin:read:accounts` or `admin:read`. An instance
administrator sees every account, anybody else those named in their grants. Without any such grant the
lists return 403, and an account outside the grants returns 404.

| `GET /api/v1/admin/accounts` | `GET /api/v2/admin/accounts` | Finds |
| --- | --- | --- |
| Local ones, with `remote` remote ones | `origin` as `local` or `remote` | Where the account is from |
| `active` | `status=active` | Not suspended. The usual page of the first version. |
| `suspended`, `silenced`, `sensitized` | The same names in `status` | Restricted by a decision, a rule for its server or, if suspended, its own server |
| `disabled` | `status=disabled` | A local profile that nobody can sign in for |
| `staff` | `permissions=staff`, `role_ids[]` | Profiles with the [roles](#getting-in) `1` and `2`. Only an administrator finds any. |
| `username`, `display_name` | The same | Names that begin like this, no matter the case. The handle has no server and may begin with `@`. |
| `by_domain` | The same | Accounts of this server, instead of an origin |
| `email`, `ip`, `pending` | `email`, `ip`, `invited_by`, `status=pending` | Nobody. Fedis has no such data. |
| | `q` | Whose handle or any word of whose name begins like this, an addition of Fedis since [M14-10](tasks/m14.md#m14-10) |
| | `status=restricted` | Whom anything limits, also a frozen login of a shared profile. The same addition. A warning and a decision about a post don't count. |

Pages have 100 accounts by default and 200 at most, newest first, with `max_id`, `since_id` and `min_id` as
[for cases](#reading-cases). `next` appears only behind a full page. An empty filter counts as missing.

Only an administrator reads the real `role`. For everybody else it stays empty, as in cases.
A login that is frozen in a shared profile does not show in a list as long as another member can sign in.

`GET /api/v1/admin/accounts/{id}` adds three fields.

| Field | Content |
| --- | --- |
| `decisions` | Up to 100 decisions about the account, newest first. Those that hold are never missing behind older ones. |
| `logins` | Who can act for a local profile, with `user_id`, `role`, `state` and `frozen`. No email and no name. |
| `last_decision` | The ID of the newest decision about the profile itself, or `0`. [Send it](#deciding-without-a-case) with the next one. |

A decision has `id`, `type`, the private `text`, `report_id`, `created_at`, `lifted_at` and `decided_by_self`, which is false for a
colleague who stays unnamed. `disable` names its `user_id`. `delete` and `mark_as_sensitive` name their `status_id`
and appear only with `moderate_post` for the account. A freeze belongs to the profile it was imposed on. Other profiles
of that login show it only as `frozen` in `logins`.

Every list leaves a `list_accounts` event with its filters and the IDs of its accounts, every look at a single one a
`read_account` event. An email address or client address that somebody searched for is not recorded.

### Deciding about an account

`POST /api/v1/admin/accounts/{id}/action` takes every field of the [reference](https://docs.joinmastodon.org/methods/admin/accounts/#action)
next to [those of Fedis](moderation.md#restrictions-and-appeals). An empty `report_id` or `warning_preset_id` counts as missing.

- `send_email_notification` has no effect. Fedis sends no email about a decision, and the affected people always
  find it in their [appeal inbox](moderation.md#appeal-inbox-and-review).
- `warning_preset_id` returns 404, as for an unknown preset, because Fedis has none.
- A field that neither knows returns 422 and nothing happens.
- The case stays open. The reference closes all cases about the account except after a warning. Close them with `/resolve`.
- The answer has the ID of the decision instead of an empty object.

#### Deciding because of a case

A decision with a `report_id` is a change of that case and raises its revision, also one about a [single post](#acting-on-one-post).
Send the displayed revision in `X-Report-Revision`, as with every other step on a case.

- If the case has changed since, the answer is 409 and nothing happens. Read case and account again.
- Otherwise the answer also has the new `revision` of the case, which `/resolve` then needs.
- Repeating the request word for word returns the first answer as long as the decision holds, and nothing is decided twice.
  Another note or type is another decision and gets 409. For a login that is frozen by then it gets 404.
- The header without a `report_id` returns 422. Clients that never send it keep working, but for them a repeated request is
  another decision.

[Migration 0168](../migrations/0168_decided_cases.sql) keeps the revision with each decision as `case_revision`.

#### Deciding without a case

Send `last_decision` from the [account](#reading-accounts) in `X-Last-Decision`, also with the second request of a freeze.

- If somebody has decided about the profile since, the answer is 409 and nothing happens. Read the account again. Decisions about single
  posts don't matter for that, and neither does lifting one.
- Repeating the request word for word returns the first answer as long as that decision holds. Another note, type or person gets 409. For
  a login that a colleague has frozen by then it is 404.
- With a `report_id` or `decision_id` the header returns 422, because a case has its own revision and nobody lifts a decision twice.
  Clients that never send it keep working, but for them a repeated request is another decision.

Several decisions of one kind are fine as long as each knows of the one before.

`disable` without `user_id` freezes the login at once if the profile has a single member and that person has no
other profile. Otherwise it returns 422. Read `logins`, name the login and [confirm its profiles](moderation.md#restrictions-and-appeals).

### Lifting a restriction

`POST /api/v1/admin/accounts/{id}/` with `unsilence`, `unsensitive`, `unsuspend` or `enable` lifts every decision of that
kind, no matter who has made it, and returns the account without `decisions` and `logins`. Every decision leaves its own
`reverse_action` event. To lift only one of several, send `reverse` with its ID to `/action`. Since
[migration 0169](../migrations/0169_people.sql) this includes a freeze, at the profile that it was imposed on and with a grant for each profile of the
login. Whatever is lifted already, belongs to another profile or lacks a grant returns 404.

- Repeating is fine if nothing is left to lift. As in the reference only `unsuspend` returns 403 then, also for an
  account that its own server or a rule has suspended.
- A rule for the server of an account keeps its effect, and so does a suspension by that server.
- `enable` ends every freeze by staff for all members of the profile and every one that was imposed on it, even if that
  person has left since. It needs `moderate_account` for each profile of these
  logins, as the freeze did, and otherwise returns 403 and frees nobody. A remote account returns 403 as well.
- A login returns to the state it had before, so an unconfirmed one stays unconfirmed. Sessions and apps stay gone.

### Reading and answering appeals

[Migration 0170](../migrations/0170_appeal_pages.sql) and `src/statuses/appeals.rs` serve `GET /api/v1/admin/appeals` with the scope
`admin:read:appeals` or `admin:read`. An instance administrator sees every appeal, anybody else those about the accounts in their
`review_appeal` grants. The appeal of a frozen login needs a grant for each profile of the freeze. Without any such grant the list
returns 403. The reference has appeals only as server-rendered pages.

- `status` is `pending`, also without it, or `closed`. Anything else returns 400. A decision that nobody has appealed is in neither list.
- Pages have 100 appeals by default and 200 at most, with `max_id`, `since_id` and `min_id` as [for cases](#reading-cases). They are in
  the order of the decisions, because the ID of an appeal is that of its decision.
- Every page leaves one `list_appeals` event with the IDs of its appeals, since it has their messages.

`POST /api/v1/admin/appeals/{id}` with `read_appeal`, `approve` or `reject` as `action` [reads or answers one](moderation.md#appeal-inbox-and-review)
and returns the same entity. It still needs `admin:write:appeals` or `admin:write`. A second answer returns 404, like an unknown appeal.

| Field | Content |
| --- | --- |
| `id`, `account_id`, `action`, `message` | The decision, whom it is about, its kind and what the affected person says |
| `approved`, `status_id` | Null until somebody answers. The post is only there for a decision about one. |
| `submitted_at`, `reviewed_at`, `reviewed_by_self` | When somebody has appealed and answered. A colleague stays unnamed. |
| `reason`, `rules` | The category and rules of the case, or `moderation` without one, as the affected person reads them |
| `decision` | The decision as in [`decisions` of an account](#reading-accounts), with the private `text` |
| `other_decisions` | How many others of the same kind hold. The restriction lasts as long as they do. |
| `target_account` | The account as in a case |
| `profiles` | The accounts that a frozen login still acts for, otherwise nothing |

An approval ends only what still holds. If a colleague has lifted the decision before, the answer counts and changes nothing else, and
`lifted_at` stays. The case itself, its reporter and its comment need `read_report`.

### Differences we keep

- **The reporter stays hidden.** `account` in a report is the actor of
  the reporting server, as in the reference for federated reports. Other
  reviewers appear the same way. `assigned_to_self` tells you your own cases.
- **Evidence is logged.** `statuses` contains only posts anyone can read.
  Restricted and deleted posts need the separate, recorded request.
- **No personal data in lists.** `email`, `ip` and `ips` stay empty. Fedis
  stores no client addresses and leaves login emails to the
  [operator commands](administration.md#operator-commands-and-recovery).
- **Decisions are independent.** Two staff members can limit the same
  profile for different reasons. The reference routes lift all decisions
  of one kind. The workspace can lift one of them.
- **Freezing names a login.** A shared profile has several. `disable`
  without `user_id` succeeds only for a profile with a single member who
  has no other profile. `enable` ends a freeze that staff imposed. A login
  [disabled by an operator](administration.md#operator-commands-and-recovery)
  stays disabled. Sessions and apps never come back.
- **Filters mean what they say.** `false` switches a filter off, while the reference only checks that
  something was sent. `sensitized` works in the first version too. `%` and `_` in a name are ordinary
  characters, and `role_ids[]` stays in the page links.

## Acting on one post

`POST /api/v1/admin/statuses/{id}/action` needs `moderate_post` for the author
and `admin:write:accounts` or `admin:write`. It accepts JSON or a form.

| Field | Value |
| --- | --- |
| `type` | `delete`, `mark_as_sensitive` or `reverse` |
| `report_id` | Optional case about the same author |
| `text` | Optional private note of up to 1,000 characters |
| `decision_id` | The decision to take back, only with `reverse` and then alone |

The answer is `{"id":"12"}` with the ID of the decision. With the
[revision of the case](#deciding-because-of-a-case) it also has the next one. A body that doesn't
fit gets 422. A missing grant, a case about somebody else, a boost, a post that is
already gone and a decision that nobody can take back any more all get 404.

- **Cover media** marks the current and later revisions as sensitive and
  keeps the author's own marking. It can be lifted. Several decisions are
  independent. As with a [limited profile](moderation.md#restrictions-and-appeals)
  this shows only on revisions with files. Open pages learn of it at once. Other
  servers learn of it with the author's next edit, because there it would look like one.
- **Remove** hides the post, its history, files and boosts at once, as a
  deletion does. For a local post keep the content for the
  [appeal period](moderation.md#appeal-inbox-and-review) and send a
  federated `Delete` immediately. A successful appeal or `reverse` restores the
  local post. Copies elsewhere stay deleted, and the notice says so.
- For a post from another server, remove the local copy and refuse to
  import it again. Never send a `Delete` for it. This is final.

The decision, audit event, notice and pending work share one
transaction, like [decisions on accounts](moderation.md#restrictions-and-appeals).

### What a restored post gets back

To every reader a removed post is a [deleted one](posts.md#version-and-deletion-records).
`fedis.removed_posts` keeps its text, revisions, recipients, files, poll and votes
where no read looks. Not even its author can open or change it.

- The post returns with the same ID, address, history and votes. Boosts, likes,
  bookmarks, replies and quotes were only hidden and show again.
- Alerts and home entries wait as well, so nobody is alerted twice. Whoever had
  not got theirs yet gets it after the restore. Only a push to a device that
  waited at the removal is dropped.
- Nothing announces the restored post to other servers, because the copies there
  are gone. This covers later edits, votes, the end of its poll, boosts by local
  profiles and its own request to quote another post. A `Delete` that is still on
  its way arrives even if staff restores the post first. The address of the post
  works again for whoever asks for it.
- The copy goes when the time for an appeal is over and no appeal is pending.
  Its files follow with the next cleanup. After that nothing can bring the post back.

## Instance settings

Keep the few settings that tell people where they are. Title, short and
long description, contact address and profile, rules, privacy policy,
languages and whether sign-up is open. Long texts are plain paragraphs
with links. Serve them through the reference's
[instance endpoints](https://docs.joinmastodon.org/methods/instance/).

A rule keeps its ID. Editing one raises its revision, and
[open cases](moderation.md#local-submission) retain the text the reporter
saw. Changing any setting needs the new `manage_instance` action, a
recent login and an audit event. Staff [appointments](administration.md#operator-commands-and-recovery)
stay with the operator commands, so a stolen browser cannot create an
administrator.

### Reading and changing the settings

[Migration 0163](../migrations/0163_instance_settings.sql) and `src/settings.rs`
serve these routes. All of them need `manage_instance`. Reading needs the scope
`admin:read`, everything else `admin:write`.

| Route below `/api/v1/admin` | Effect |
| --- | --- |
| `GET /instance` | Every setting with `revision`, `updated_at` and `updated_by` |
| `PATCH /instance` | Change the fields in the JSON object and return the same page |
| `GET /rules`, `GET /rules/:id` | All current rules, or one that may be retired |
| `POST /rules`, `PATCH /rules/:id` | Add or edit a rule with `{"text":"…"}` |
| `DELETE /rules/:id` | Retire a rule |

| Setting | Limit |
| --- | --- |
| `title` | 100 characters in one line. Without one, visitors see the domain. |
| `description` | 200 characters |
| `extended_description`, `privacy_policy` | 20,000 characters each |
| `contact_email` | One address with a domain |
| `contact_account` | The handle of a local profile that is not suspended |
| `languages` | 10 distinct language tags such as `de` or `en-GB` |
| `registrations` | The [sign-up switch](administration.md#public-signup) |
| Rule `text` | 1,000 characters, 50 current rules |

`mail_delivery` in the answer says whether this server can send email. Without it nobody could confirm an
address, so `"registrations": true` returns 422, also as a repetition. Closing always works.

An empty text or list clears a setting. `null` and unknown fields return 422.
Send the displayed revision in `X-Instance-Revision` or `X-Rule-Revision`.
A stale one returns 409 and changes nothing. A change by SQL also raises the revision
and leaves `updated_by` empty. Without the grant every route returns 403.
Repeating the current value is no change and leaves no event.

Texts are stored as written. The two long ones and `description` in the v1 document
are served as HTML paragraphs in which addresses and hashtags become links as in a post. Everything
else in them is escaped. All other texts are plain text for the client to escape.
A suspended contact profile is missing from the public documents until the suspension ends.
The setting itself stays. Reports can still name a rule that was retired while
somebody was writing, as in the reference.

The audit events `manage_instance` and `manage_rule` record revision, old and new values.
The contact address and the long texts appear only by name under `changed`.

### Editing them in the workspace

`/admin/instance` shows the settings beside a preview of [`/about`](web-client.md#about-the-instance), then the rules and the switch
for sign-up. Above them stands who changed a setting last and when. For a rule only the audit trail knows that.

- The page reads the settings right before each change and sends only what somebody has changed on it. Two people
  who edit different settings do not notice each other. If both have changed the same one, nothing is sent.
  The page names it, keeps the typed text and offers "Save anyway" and "Use their version".
- A rule that a colleague has changed meanwhile stays open with both versions. If it has been retired, the text
  can become a new rule. Nobody can retire a rule in words they have not seen.
- After a lost answer the page compares first, so nothing is added twice and the own change does not look like that
  of a colleague.
- A name, a contact address or a text that Fedis would refuse stays in its field and is not sent. Only Fedis knows
  whether the contact profile exists.
- Opening sign-up asks first and says that nobody approves an account, that new accounts can post at once and that they
  stay. Closing it says that codes on their way stop working. Without mail delivery the button rests and the text
  says what an operator has to do.

### Email domain blocks

The Sign-up section lists the blocked domains with controls to add and remove them. Staff with
`manage_instance` can use `GET` and `POST` on `/api/v1/admin/email_domain_blocks` and `GET` and `DELETE`
on `/api/v1/admin/email_domain_blocks/:id`. Reads accept `admin:read` or `admin:read:email_domain_blocks`,
and changes accept `admin:write` or `admin:write:email_domain_blocks`. Lists order IDs from newest to
oldest and use `limit`, `max_id`, `since_id`, `min_id` and `Link`.

Send the domain in `domain`. Fedis stores its lowercase ASCII IDNA form and applies the block to
that DNS name and its children. Each entry has `id`, `domain`, `created_at`, an empty `history` and
`allow_with_approval: false`. Sending `allow_with_approval: true` returns 422. A successful deletion
returns `{}`. List and detail reads are audited. A creation or deletion records the rule ID and
domain in `manage_email_domain_block` without logging anyone's email address.

## Left out

| Reference feature | Reason |
| --- | --- |
| Measures, dimensions, retention and server checks | Operators watch [health and alerts](operations.md#health-and-alerts). |
| Approval, rejection and deletion of accounts | Sign-up needs no approval. Suspension already hides a profile. |
| IP blocks and email address hashes | Fedis stores no client addresses. A suspended login keeps its email taken. |
| Limited federation with allowed domains | Fedis federates openly and restricts by rule. |
| Trend and hashtag review | There are no trends. |
| Roles, invitations, relays, webhooks and warning presets | Small teams decide in the queue. |
| Announcements, custom emoji and appearance | Not needed to run an instance safely. |
| Shared blocklists | An import must be [reviewed before it applies](moderation.md#spam-controls). Decide on that step first. |
