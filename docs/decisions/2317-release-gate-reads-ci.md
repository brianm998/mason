# 2317: the release gate reads CI from the `[ci]` adapter

Status: accepted (task 2594)

## Context

`DaemonJudge::ci` returned `Unknown` for every sha, so every release build was refused unless the owner passed `--ci-override`, and no automatic build could start.

## Decision

- The gate's CI input is the runs of the sha, listed through the project's `[ci]` adapter
  (`BuildSystemAdapter::commit_runs`), not a second GitHub client. `GateFacts` and the gate stay as they were.
- Which runs count: the configured workflows, else `push` runs; a train's release workflows never.
  Red beats running; only all-finished-and-passing is green.
- An automatic start whose CI is still running waits (no build number spent); a manual start is
  refused by the gate with the reason.

## Consequences

A project whose CI adapter cannot list a commit's runs stays unknown, with that said in the refusal.
No protected file is touched.
