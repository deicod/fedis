# Fedis implementation tasks

The [roadmap](../roadmap.md) describes the product in fourteen milestones.
Each numbered section below is a separate assignment for a fresh session.
The first assignment is [M1-01](m1.md#m1-01). Each checkbox records its
own result. The order below is a recommendation. Only the dependencies
on the `Requires` line are prerequisites.

| Milestone | Work |
| --- | --- |
| [M1](m1.md) | Build and measure a local instance |
| [M2](m2.md) | Register applications and manage app tokens |
| [M3](m3.md) | Sign in, manage memberships and authorize a client |
| [M4](m4.md) | Publish local posts and run durable jobs |
| [M5](m5.md) | Exchange activities with a Mastodon peer |
| [M6](m6.md) | Serve timelines and live events |
| [M7](m7.md) | Add interactions and media |
| [M8](m8.md) | Search and deliver notifications |
| [M9](m9.md) | Moderate, operate and recover an instance |
| [M10](m10.md) | Publish from self-hosted Elk and edit profiles from Mastodon for Android |
| [M11](m11.md) | Read an instance in its own web client |
| [M12](m12.md) | Write, react and find people in the web client |
| [M13](m13.md) | Manage sign-in, recovery and teams in the web client |
| [M14](m14.md) | Moderate and administer in the web client |

Start the web client with `python3 docs/tasks/brief.py M11-01`. The backend
tasks [M11-03](m11.md#m11-03), [M11-04a](m11.md#m11-04a), [M11-08](m11.md#m11-08),
[M11-08a](m11.md#m11-08a), [M11-12a](m11.md#m11-12a), [M11-12b](m11.md#m11-12b), [M11-12c](m11.md#m11-12c), [M11-12d](m11.md#m11-12d), [M11-14a](m11.md#m11-14a), [M12-01](m12.md#m12-01), [M12-02a](m12.md#m12-02a), [M12-08](m12.md#m12-08), [M12-11](m12.md#m12-11), [M12-11a](m12.md#m12-11a) and [M12-13a](m12.md#m12-13a) need no client code and
can start at any time. All of them are independent of the
[Android notification check](m9.md#m9-23).

After [M12-04](m12.md#m12-04) members can read and write in the browser.
The staff workspace needs only [M11-01](m11.md#m11-01) through
[M11-09](m11.md#m11-09) to handle cases. Do M14 before M12 if moderation
is more urgent. Reporting, answering a decision and staff alerts
([M14-04](m14.md#m14-04), [M14-12](m14.md#m14-12), [M14-16](m14.md#m14-16))
then wait for M12.

## Starting a session

Select new work from up-to-date `main`. A checked box on a task branch is
provisional until its PR merges. Resume an existing task on its branch
using its PR and handoff. A new chat can start with one sentence.

> Work only on M1-01 using docs/tasks/README.md and docs/tasks/m1.md.

Substitute the desired ID and file. Alternatively, print a standalone
assignment with `python3 docs/tasks/brief.py M1-01` from the repository root.
It includes shared instructions, milestone context, the selected task and
the results of its direct prerequisites. Without an ID it selects the
first unfinished assignment whose prerequisites are checked. Use
`python3 docs/tasks/brief.py --check` to check the task list offline.
An explicit ID with unfinished dependencies prints a preview. Python
is optional for reading the plan and has no role in the server.

## Session instructions

Work on one ID in `deicod/fedis`. The repository is the source of context.
Paths in task links are relative to `docs/tasks/`. Read the milestone
introduction, the selected section, its linked design sections and the
results of its prerequisites. Inspect `git status` and the relevant code
and tests. Confirm that the starting behavior exists. Preserve unrelated
work. Do not assume a clean clone includes local changes.

Choose new work only from up-to-date `main`. Checkboxes on other branches
are provisional. For an active assignment, remember the starting branch
(normally `main`) and fetch `origin/main`. Create a branch from it before editing,
for example `task/m1-01-rust-package`. When resuming, reuse the existing
branch and PR and retain the original return branch. A preview or read-only
review never starts this workflow.

Fedis is a Rust Fediverse backend. Use one package, a library and one
binary, Tokio, Axum and SQLx with PostgreSQL 19+. The web client in `web/`
uses Svelte, TypeScript and Vite. Keep security ahead of
Mastodon compatibility. Bound concurrency and memory. Test with disposable
data and isolated peers. Never include secrets in logs or handoffs.
The reference is Mastodon v5.0.4. Consult specific files in the optional
`.reference/mastodon` checkout only as needed. Verify behavior before
advertising it. A reference result alone leaves Fedis compatibility open.

Treat the task as the scope and the verification paragraph as acceptance
criteria. Keep later tasks out. For a planning task, deliver its documented
decision or open question with examples. For an implementation task, add
the focused tests, implement the behavior, exercise failure cases and run
affected checks. For Rust changes use `cargo fmt --check`,
`cargo clippy --locked --all-targets -- -D warnings` and `cargo test --locked`
once the package exists. For changes under `web/` run the
[web checks](../web-client.md#checks) once that package exists. Record any
unavailable check explicitly.

### Context budget

Aim well below **200,000 tokens for the entire session**. Count instructions,
source, tool output, edits, tests, review rounds and the final handoff. A useful
planning target is 40,000–80,000 tokens. Use the smaller available window
when necessary. Prefer relevant sections, focused searches and short
failure excerpts. Keep full build logs outside the conversation.

If the work appears likely to exceed about 150,000 tokens, keep the rest
for verification and handoff. Split at a testable boundary before reaching
the limit. If usage is unknown, split when the work needs a second
independently testable change or a new investigation beyond the brief.
Keep existing IDs stable. Insert a follow-up such as `M1-04a` with its own
inputs and checks and update the next dependency. Preserve all original
acceptance criteria. No estimate guarantees actual model usage.

### How much to check

Up to M12-13a a task took 50 to 90 minutes, much of it for checks that nobody
had asked for. Since 2026-12-26 this is enough, together with the verification
paragraph of the task.

- **Always.** Focused tests for the change, the Rust or web checks above, the
  whole Rust suite once before the PR and the Codex review.
- **Browser drill.** Only the parts that the change touches, in all three
  engines. Run the whole drill if something changes that most pages share, such
  as the list of posts, the navigation, the store or the connection, and in
  [M12-18](m12.md#m12-18).
- **English WebKit story.** It often misses the time of an answer, with about
  650 ms instead of 200, on `main` as well. Note it and go on without a
  comparison. Any other failure needs an explanation.
- **Weakened copies.** Only for rules about who sees something, permissions and
  lost data. Run them once, on the final version.
- **Own scripts.** Try a comparison or a measurement with one small case before
  the full size.

Say in the result what was left out.

### Prepare the task result

Update the selected section in its milestone file. Check its box only
when its acceptance criteria pass. Append a short paragraph starting
with `**Result.**` naming actual files and interfaces, important decisions,
test commands and results, and remaining limitations for the next session.
If incomplete, leave the box open and append `**Handoff.**` with the last
working state, exact blocker and next check to run. Resume that ID before
dependent work. Keep the note current and replace stale notes. Record
the result even for a task that only changes documentation.

Record cross-cutting decisions in their design document. Keep [compatibility
results](../compatibility.md#comparing-results) and [M1 checks](../roadmap.md#m1-acceptance-checks)
aligned with actual evidence. Include the checkbox and result in the task
PR so that they reach `main` with the reviewed change. Select dependent
work only after the merge.

### Pull request and Codex review

1. **Open one PR.** Run affected tests and `python3 docs/tasks/brief.py --check`.
   Inspect the diff, commit only task files, push the branch and open a
   ready-for-review PR into `main` in `deicod/fedis`. Include the task ID,
   summary and test results. Keep all fixes in this PR. Never push the task
   directly to `main`.
2. **Wait for the automatic Codex review.** Track the PR head SHA and the
   start of this round. Poll the PR conversation, submitted reviews, inline
   threads and reactions on the PR and the latest review request. Use a
   delay between checks. Only count signals from the Codex GitHub app.
   👀 means work is in progress. A new 👍 or an explicit clean review can
   indicate completion. Silence, a disappearing 👀 and reactions from
   other users do not establish a clean result.
3. **Verify every finding.** Check it against the current diff, behavior
   and tests. Fix confirmed issues, add regression coverage where applicable
   and record the evidence for any finding that does not apply. Recheck
   affected tests and update the task result if needed. Commit and push
   fixes together. Never discard an unresolved finding to unblock a merge.
4. **Request another round.** After every round with findings, even when
   all were disproved, post one top-level PR comment containing exactly
   `@codex review`. Record that comment's ID, time and the current head.
   Wait again from step 2. Repeat until Codex reports no findings. If the
   automatic review never starts, request it once in the same way. Avoid
   duplicate requests while a review is running.
5. **Confirm the reviewed commit.** A new push invalidates earlier results,
   including a push to resolve conflicts. Check the reviewed SHA when
   available. Reactions have no commit ID. Accept a fresh Codex 👍 only
   when it unambiguously belongs to the current round on an unchanged
   head. If unclear, request a fresh review after pending reviews finish.
   Recheck threads, findings, required checks and merge rules immediately
   before merging. Wait for in-progress checks and handle failures.
6. **Merge and return.** Pin the merge to the clean head, for example
   `gh pr merge "$pr" --merge --match-head-commit "$reviewed_sha"`.
   If the head changed, review it again. Verify GitHub reports the PR
   merged, fetch `origin/main` and switch back to the original branch.
   On `main` run `git merge --ff-only origin/main`. Preserve unrelated work.
   Report the PR URL, review outcome, tests, merge commit and current
   branch. Leave the next assignment for a new session.

If review or merge cannot proceed, leave the PR open. Preserve the PR URL,
branch, head SHA, latest request, outstanding findings and return branch
in the session handoff. Resume the same PR. An interruption, timeout or
review service error never counts as approval.

## Maintaining the list

Later milestones are a proposed sequence. Before starting each one,
compare its contracts with the code and decisions made so far. Update
outdated references or split a task if a design decision changes its
scope. A proposal remains open until settled. For a missing prerequisite,
identify the responsible ID and leave the assignment open.
Carry both the working tree and the handoff forward when changing machines.
