# Working on Fedis

For a task ID, use [the session instructions](docs/tasks/README.md#session-instructions)
and the matching section in `docs/tasks/m*.md`. Run
`python3 docs/tasks/brief.py M1-01` with the requested ID to print its brief.
Work on one assignment per session. A preview or a review-only request
does not authorize changes.

For every assigned change, including documentation, follow
[the pull request workflow](docs/tasks/README.md#pull-request-and-codex-review).
Use one branch and one PR per task. Never push the task directly to `main`.
Wait for Codex, verify findings, fix confirmed issues and request another
review with `@codex review` after each round with findings. Merge only the
reviewed head after a clean round and successful required checks. Verify
the merge, return to the starting branch and report the PR link.
