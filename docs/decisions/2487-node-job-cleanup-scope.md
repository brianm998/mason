<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2487: scope node job cleanup to job directories

Status: accepted.

The job-end orphan sweep examined all processes owned by the node user and could signal
processes whose parent was PID 1. The log from task #2778 lists launch agents, Git maintenance,
and a Gradle daemon among the targets. The same log ends at the split replay assertion that
each shard ran once. The reported origin-base test failure needs independent verification
because the supplied tail does not show its failure.

Keep the cleanup boundary from `bdc577c6d`. Before releasing a slot, the node reaps leftover
processes associated with that slot's worktree and Cargo target cache. The existing
`node_leftovers` integration test exercises a detached process inside the slot.

The s2712 exit gate exercises the other side of that boundary with an offline Gradle daemon
outside the job directories. It checks that the same process serves builds before and after
the exact origin-base and split replay tests. A private Gradle user home limits fixture
cleanup to the daemon the gate starts.
