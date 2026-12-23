# 3346: a red nightly's fix task names the open debts its failing tests cover

Status: accepted (task 3561).

A red nightly is where skipped tests first fail, and its fix task listed every task in the range
since the last green. Now `crates/daemon/src/nightly_suspects.rs` ranks the open debts (any scope)
of tasks landed in that range by how many of the group's failing tests their changed files reach:
cargo tests through the coverage map (`covmap`), exit scripts through the exit-script map
(`exitcov`). The list goes at the top of the task body, above the range note, as
`#T (debt #D, scope): covers <test>, <test>`.

- Unknown coverage (test or script not in the map, file never measured, no map) is listed
  separately as "may be the cause", never dropped.
- The failing tests are the fix task's own units (exit scripts by path, tests by name); a job
  that names none leaves every debt unknown.
- A changed file no suite reads (`affected::reads_none`) does not make a debt unknown, or every
  task's stage note would. A merge of the base into a task branch is not that task's change.
- Debts that reach none of the red tests are only counted in one line.
- Debts stay open; grouping and `max_tickets` (#2898) are unchanged. Only red groups get the list.
- No protected file is touched.

Not verified: the suspect list against a real nightly's maps; only maps built in tests.
