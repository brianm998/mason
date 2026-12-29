<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3691: rustfmt over every tracked file

`cargo fmt` finds files by following `mod` lines. The daemon's module lists are generated
(`daemon_mods!`, `it_modules!`), so it skipped most of the daemon and every gate stayed green.

**Decision.** `scripts/check-fmt.sh` passes every tracked `.rs` file to one `rustfmt --check`
call, with the workspace edition; `--fix` formats them.

- The `fmt`, `lint` and `lint-fix` suites and CI's lint job run the script beside `cargo fmt`
  since #4338 (s4324). `workspace_is_fmt_clean` does not yet: it judges the whole merged batch,
  so a follow-up task extends it once develop is clean under the script. The formatting and the
  script landed first (#3851): with the gate and the reformat in one change, other tasks'
  unformatted files in a merged batch turned it red with nothing able to repair them.
- One call with all the files. `skip_children` is unstable and is not used.
- No file is left out: none of the tracked files is generated or unformatted on purpose. One
  that becomes so is named by its own `case` line in the script, with the reason.
- Untracked files are not checked; a gate judges commits.
