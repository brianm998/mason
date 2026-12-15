# 1785: A node prepares its build directories before every job

Status: accepted (stage 1795, task 2021).

On 2026-12-07 every slot on node marmot held 0.7 to 1.7 million entries in `target/debug/deps`, 99.5% stale `*.rcgu.o` sets. The landing `lint` took 20 to 35 minutes there against 2 to 3 on a fresh runner. Decisions 0482 and 0561 prune and bound exactly this on the coordinator, but only for builds the coordinator starts (`taskcache::prepare_for_build`); a node's slots keep `target` on purpose and nothing looked at them.

## What changed

- **Before every job.** `drive` (`node_run.rs`) calls `prepare_build_dirs` once per job, after the checkout and before the step host starts. `node_builddirs::prepare_job` runs `taskcache::prepare_dir` (the same prune, 15-minute grace, 2 MB `deps` limit and rename-aside with background removal) on the slot's `target` and each `target/<triple>`, and on the cache directory the job's cargo will use.
- **Which cache directory.** Worked out from the job's commands and env: `--target-dir` in a command (with `$HOME`, `~` and `$(basename "$PWD")` expanded), `CARGO_TARGET_DIR=` in a command, then `CARGO_TARGET_DIR` in the job env. Only a path under `~/.cache/mason-target` or the slot is accepted; anything that cannot be worked out is left alone and only the slot's `target` is prepared.
- **Order.** The slot belongs to the job about to run. A cache directory is named by the slot's name, so if another job (any coordinator) holds a slot of that name it is skipped with a note.
- **Leftovers.** At node start `.removing-*` beside a slot, its `target` and `~/.cache/mason-target` are queued for removal. `git clean` in `prepare_slot` now excludes `/.removing-*`, so it does not do that removal synchronously.
- **Visibility.** The node status has `build_dirs`: per slot, each directory's `deps` size (one `stat`, never a listing) and `over_limit`. `mason node status` prints them with a warning, `mason node doctor` has non-blocking `build dirs` checks. What was pruned or renamed is in `prepare.log` (the first part of the job's output) and the node's log.

`split-debuginfo` is unchanged.

## Not verified

The unit tests of `node_builddirs` and `scripts/exit/s1795.sh` could not be run in the author's session (every `run_check` unit run on the node timed out in its build or in unrelated tests); the build and clippy check passed. The exit test relies on a 120k-entry directory reporting more than 2 MB as its own size, which it checks and reports if the file system differs. The race between the busy-slot check and the rename is not closed by a lock.

## Amendment 2026-12-15: the bound is 8 MB, and every job reports its directories

A node's slot builds the whole workspace, so its live `deps` is 2 to 3.4 MB and the 2 MB limit threw it away on most landing runs (see the amendment to decision 0561: the bound is now 8 MB, pruning applies under it). `node_builddirs::prepare_job` now writes one line per build directory to `prepare.log` and the node's log: the `deps` size before the job and what was done (pruned N and kept, nothing stale and kept, or renamed aside). `scripts/exit/s1795.sh` plants more than 8 MB for the oversized directory. Exit test s2870.
