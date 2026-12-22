# Working on Fedis

For a task ID, use [the session instructions](docs/tasks/README.md#session-instructions)
and the matching section in `docs/tasks/m*.md`. Run
`python3 docs/tasks/brief.py M1-01` with the requested ID to print its brief.
Work on one assignment per session. A preview or a review-only request
does not authorize changes.

For minimal, low-risk changes such as a version-only bump in `Cargo.toml`
and `Cargo.lock` or a small documentation correction, work on up-to-date
`main`. Run the affected checks, inspect the diff, commit only the intended
changes and push directly to `origin/main`. Verify the push and report the
commit. Skip the task branch, PR and Codex review. This exception takes
precedence over the branch and PR instructions in `docs/tasks/README.md`
and the tagged release instructions in `README.md`. For a release, tag
the verified version commit.

For all other changes, follow
[the pull request workflow](docs/tasks/README.md#pull-request-and-codex-review).
Use one branch and one PR per task. Never push the task directly to `main`.
Wait for Codex, verify findings, fix confirmed issues and request another
review with `@codex review` after each round with findings. Merge only the
reviewed head after a clean round and successful required checks. Verify
the merge, return to the starting branch and report the PR link.
