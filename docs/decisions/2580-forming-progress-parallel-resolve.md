<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2580: forming progress and parallel conflict resolution

Status: accepted

Assembly reports progress through a callback, and a forming batch is judged by the time since it last merged or resolved something. Independent conflicts (disjoint files, each conflicting with the base alone) are resolved by up to `[resolve] parallel` sessions in side worktrees; the resolved merge is merged into the batch in queue order, and one that no longer applies is resolved again in series. Each gate stays as it was: the audit and the check hook run on the result in the batch.

Chosen over resolving against the batch state in parallel: a side resolution is exact for the base, and git decides whether it still fits the batch, so no resolution is trusted past what a merge accepts.

Resolver runs go to a jsonl file beside the existing run log rather than a new store table, because store migrations are append-only and a log of runs needs no query.

Not verified: real model sessions; behaviour with `parallel` above 4.
