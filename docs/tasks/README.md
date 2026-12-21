# Fedis implementation tasks

The [roadmap](../roadmap.md) describes the product in nine milestones.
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

## Starting a session

Open the working tree containing the planning files, prior changes and test
results. A new chat can start with one sentence.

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

Fedis is a Rust Fediverse backend. Use one package, a library and one
binary, Tokio, Axum and SQLx with PostgreSQL 19+. Keep security ahead of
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
once the package exists. Record any unavailable check explicitly.

### Context budget

Aim well below **200,000 tokens for the entire session**. Count instructions,
source, tool output, edits, retries, tests and the final handoff. A useful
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

### Finish this assignment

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
aligned with actual evidence. Tell the user what passed, what remains and
which task follows. Leave the next assignment for a new session.

## Maintaining the list

Later milestones are a proposed sequence. Before starting each one,
compare its contracts with the code and decisions made so far. Update
outdated references or split a task if a design decision changes its
scope. A proposal remains open until settled. For a missing prerequisite,
identify the responsible ID and leave the assignment open.
Carry both the working tree and the handoff forward when changing machines.
