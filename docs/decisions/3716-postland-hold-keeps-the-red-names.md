# 3716: A post-land hold keeps what was red and lifts only on proof of it

Status: proposed (task 3977; amends 1662; waits for the owner's approval, as it changes when admissions resume).

## Decision

A post-land hold keeps the red names: each `(suite, test or script)` that ran and failed, or the suite alone when it did not build. A verified batch, a range with no suite to run, a green range and a green rerun lift it only as far as each name is proved green on that commit's tree:

- it passed in a run landing made on that tree (in any suite that runs the same tests: the cargo family, the exit runners), or has a green row in the per-test store with no red row, or
- the suite has a whole green run on the tree.

A build red needs the suite itself to have built and run. A partly proved hold keeps the names that are left. Unchanged: the owner's lift, the base-red lift and the run it makes when the fix task is canceled or closed. A hold written before this, with no names, lifts as before. The hold is written before the bisect, which only refines its reason; a hold lifted while the bisect runs stays lifted. A revert lifts its own red only: an older hold that names something stays.

1662 said "a green post-land run, or a fully verified batch landing, lifts the hold". Exit scripts are now narrowed at landing, so a batch is no longer proof of what was red.

## Why

On 2026-12-25 batch #2276's post-land run was red on s1336. A batch that ran 18 exit scripts and left 506 owed landed and, by the times in the log (the line named no batch), lifted the hold. Develop stayed red for about another hour and a half while batches formed on it.

## Consequences

- Holds last longer; the owner accepted that on 2026-12-25.
- A fix that lands through a batch which does not run the red name leaves the hold in place until a later run proves it, the base-red lift does, or the owner lifts it. The base-red lift runs a suite with no CI job once the base has moved.
- What passed in a run on this Mac is remembered in memory for the newest 64 trees; a restart forgets it, which only keeps a hold longer.
- `postland_holds` has a new column, `red` (append-only migration), so `migrations.rs` and `migrations.lock` change.
- `suites/run.rs` (protected) records the passes and keeps each red's error in the run's report, so the ledger entry of a post-land red carries its first error and project.
