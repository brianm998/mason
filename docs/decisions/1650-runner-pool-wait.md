# 1650: a job queued behind a full runner pool is a wait

Status: accepted (owner approval needed: `landing.rs` is protected)

## Context
Batch #1153 opened a cause diagnosis while one CI job waited for a macOS runner. `no_runner` needs every job queued, so a run with finished jobs raised the plain `ci-stuck` key.

## Decision
A pending run with no job running and one queued is a runner wait. If the broker's `gha-macos` or `gha` pool is at its limit, raise `ci-stuck-outside` with the pool text and keep waiting until `timeout_s`; no diagnosis, no re-dispatch. With room, the single re-dispatch of #1441 applies. Cause cards also see tasks landed in the last 14 days, marked landed.

## Consequences
The change only decides whether a pending run calls for a diagnosis; it gives no verdict and a red stays red. The pool is chosen without knowing the job's runner kind.
