<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2490 — keep node job cleanup within the job's directories

At `fe71a355ab`, `Jobs::spawn` called `stop_orphans` after each job. That function selected
processes owned by the node user with parent PID 1, subject to age and process-group exclusions.
It could signal processes outside any job directory. The supplied #2781 `cargo-workspace` tail
shows the sweep targeting `secd`, `cfprefsd`, and the Gradle daemon. The tail ends at a replay
assertion and does not include the assertion values. The base's `test-macos` job was skipped in
[GitHub Actions run 49154287442](https://github.com/brianm998/mason/actions/runs/49154287442).

Commit `bdc577c6d` removed the orphan sweep. In `crates/daemon/src/node_run.rs`, `Jobs::spawn`
calls `stop_leftovers` with the job's slot and, when available, its matching cache directory under
`~/.cache/mason-target`. It releases the slot after cleanup. The selector in
`crates/daemon/src/node_mem.rs` checks the process owner and whether its executable or working
directory belongs to those roots, and excludes the node process itself.

Keep that cleanup and enforce both shard regressions with the cargo-only exit check in
[`s2715`](../stages/s2715.md). It checks that each shard runs once, a red shard makes the suite red,
and a replay reuses completed shard results. Both cases and the leftover-selection unit test passed
in the scoped `cargo-workspace` gate on `marmot`. The exit runner reported `PASS s2715`.
