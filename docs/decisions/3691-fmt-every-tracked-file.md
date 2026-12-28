<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3691: rustfmt over every tracked file

`cargo fmt` finds files by following `mod` lines. The daemon's module lists are generated
(`daemon_mods!`, `it_modules!`), so it skipped most of the daemon and every gate stayed green.

**Decision.** `scripts/check-fmt.sh` passes every tracked `.rs` file to one `rustfmt --check`
call, with the workspace edition; `--fix` formats them.

- No gate runs the script yet. The formatting and the script land first, and follow-up task #4338
  adds it beside `cargo fmt` in the `fmt`, `lint` and `lint-fix` suites, CI's lint job and
  `workspace_is_fmt_clean`. With the gate and the reformat in one change, other tasks'
  unformatted files in a merged batch turned it red with nothing able to repair them.
- One call with all the files. `skip_children` is unstable and is not used.
- No file is left out: none of the tracked files is generated or unformatted on purpose. One
  that becomes so is named by its own `case` line in the script, with the reason.
- Untracked files are not checked; a gate judges commits.
