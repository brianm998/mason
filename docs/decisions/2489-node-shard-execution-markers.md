<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2489: Record each test shard's executions in its own file

Task #2780 was filed against `fe71a355ab`. The saved log shows the node's former
orphan sweep attempting to stop unrelated processes and a replay assertion failure.
It omits the assertion values and the output from the cache test.
`bdc577c6d` had already removed the process-wide sweep and kept cleanup scoped to
the node's own work directories. MASON reported the scoped baseline check for the
two regressions green on marmot at `24710a8de3`.

Each fixture now appends to one file per shard. The shard command fails if its
append fails. The test requires the exact contents of every expected file, so a
missing write or extra execution fails at the shard that produced it. This keeps
the original split widths and the deliberately red shard. The cache fixture uses
deterministic 64-digit hex keys for each tree and shard, so the node needs only
the shell to produce the keys.
