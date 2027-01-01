<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4737: the regression set runs as the first part of a batch's cargo run

Task #4991. A full batch ran the `regression` suite as a stage of its own, then started the same
test programs again. Where the round runs `cargo-workspace` on this Mac, the set is now that run's
first part (`first_lines` in the file `MASON_RUN_JSON` names).

- The runner builds the set with the lines' own `-p` and target selection, so a narrowed run
  still runs all of it. It reports what passed, what failed and what no test answered.
- `regression` counts as passed only when every name of every line ran and passed. A test that
  failed and passed the cargo run's rerun passed.
- A red the cargo run names stays that suite's red, so the rerun covers only the red tests. Land
  now on the whole batch does not pass it, as it does not pass a red regression set.
- Anything less (a name that did not run, no report, a red the cargo run excused or never
  reported) runs the `regression` suite by itself afterwards, which judges it.
- Land now waits only while the report says the set is running. Before the runner has started
  (a wait for a slot, the suite's build) Land now ends the cargo run as before, and the
  `regression` suite then runs by itself.
- The script decides nothing about the verdict; a report is read only for the `regression` suite.
