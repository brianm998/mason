# 2383: CI reads in landing retry on network errors and hold the batch

Decision: a network error on a CI read in `ci_verify` is retried with the git calls' backoff;
if it persists the batch is held (no failure charged), not failed as a service error.
Why: a one-minute DNS drop on 2026-12-12 failed star batch #1481 and all eight members.
Trust: `crates/daemon/src/landing.rs` is protected; this changes how a batch ends on a service
error (network only), so it needs the owner's approval. Non-network errors are unchanged.
