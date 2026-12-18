# 2925: a node split builds once; the limit counts tests, not builds (#3152)

## Decision

A node's share of a split check is built once:

- room for one job (width 1): the share is one job in one slot. Its build step runs the suite's
  shard command with `MASON_EMIT_MANIFEST`, its command then runs each owned shard in turn with
  `MASON_SHARD` and `MASON_PREBUILT` set. Each shard's output sits between marker lines and is
  reported as its own part.
- room for more: one job builds into a directory of the node (`MASON_NODE_PREBUILT_ROOT`, default
  `~/.cache/mason-prebuilt/<run>`), then the shards run as jobs with `MASON_PREBUILT` set.
- only a shard command that runs `scripts/test-shard.py` builds once; others run as before.

The limit: `Budget` has a build allowance (twice the last recorded build there, 5 to 40 min, 20
min with none). The tests' limit counts from the line `mason-share: tests start`; before it only a
build longer than its allowance counts. The job's own limit is the check's limit plus the allowance.

Shards beyond the node's width go to GitHub at the start (`node_split::plan`), as before.

## Why

Each shard on a busy node was its own job in its own slot and rebuilt the workspace (4-6 min
each), and the shared limit did not count the builds. Decision 2818 left node splits alone because
slots have different checkout paths; one slot has one path, which settles the width-1 case.

## Trust

No protected file is changed: `test-shard.py` is used as it is.

## Not verified

See stage s3172: no real node run; cross-slot sharing depends on baked checkout paths.
