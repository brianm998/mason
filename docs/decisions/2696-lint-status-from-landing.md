# 2696: the push CI skips lint steps a landing batch already ran

Status: accepted for owner approval (touches `.github/workflows/**` and `landing.rs`, both protected).

## Decision

After a batch's lint tier ran clean on the commit it is about to push to develop, the daemon posts
the commit status `mason/lint` = `success` on that sha. The push `lint` job reads it and skips
`cargo fmt`, `cargo clippy` and `check-spdx.sh`. It is posted only for a fast-forward to the
verified sha, from a tier the daemon ran itself on exactly that sha; otherwise nothing is posted.
A missing, late, red or unreadable status, a pull request, a branch other than develop and
`workflow_dispatch` run every step as before.

## What landing's lint covers

Landing's `lint` suite runs spdx, `check-workflows.sh` (a YAML parse), the exit guards, fmt, clippy
and `features`. It does not run `check-action-pins.sh`, `tokens --check`, `mascot --check` or
cargo-deny, so those four stay unconditional in ci.yml.

## The `windows` job

Not skipped. Landing's `windows-check` is `cargo check` only; the job runs build, clippy, tests of
three crates and a `masond --demo` smoke. A status from the suite cannot stand for the job. To skip
the job, `windows-check` would have to run the same four steps on the same runner type, which moves
the cost from the push to the batch and saves nothing unless the batch run is cheaper. The owner can
decide that later. `mason/windows-check` is still posted when the suite passed, for a later use.

## Risk

A wrong green status would skip a real lint. The post is made from `lint_clean_sha`, which needs
every suite of the tier to have run to a pass on the worktree HEAD, and `lint_status_plan` needs
that sha to equal the pushed head.
