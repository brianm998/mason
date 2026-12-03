# 1508: the daemon writes the agent's wait line

Status: accepted (#1524).

## Context

Both monitors and the CLI printed their own words for an agent waiting on a check, from `state` and `place`. They could not say which check, which queue or how far.

## Decision

The daemon builds one `summary` line and `detail` lines per waiting agent (`crates/daemon/src/agentwait.rs`) and sends them in `ActiveModel`. The clients print them as they are and only count by state, place and `queue`. A run quiet for longer than its suite usually takes (ten minutes with no history) is marked with the fact "no output for N, longer than the usual M"; it is never called stuck.

## Alternatives rejected

- Each client builds the line from fields: three copies of the wording would drift.
- Reuse the batch wording only: a batch has no queue place or holder; the progress records and `github_activity` are reused instead.
