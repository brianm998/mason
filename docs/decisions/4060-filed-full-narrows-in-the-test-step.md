# 4060: a task filed `full` narrows in the test step

Status: accepted (task 4329, owner 2026-12-27). Amends 3100 (#3302) and 3116 (#3303), and replaces
what 3693 said about the exit scripts of a filed `full`.

**Decision.** A task filed `full`, without `override` and with nothing that widens to `full`, makes
the `medium` pick in its test step (changed files and coverage, plus the smoke set) and always adds
the regression set. Exit scripts and client suites are selected as at `medium`.

**Still whole in the test step.** A level the selector widened to `full`, and a change of that kind
(`Cargo.toml`, `build.rs`, `.mason/**`, a migration, an unplaceable path) filed as `full`: there is
no measured pick for it. `full` with `override` means exactly `full`.

**Landing.** Unchanged: a batch runs the widest level of its members, and what a landing with only
the cheap checks leaves out is still run or owed after it.

**Why.** A filed `full` held a test slot for a whole run of about 9,100 tests, and the same set then
ran again at landing.

**Trade-off.** A red that only the whole run would show is now found at landing, not in the test
step. Nothing lands with less.
