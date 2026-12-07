# 1658: exit scripts are selected from the measured map, never from words

Status: proposed (owner-requested change, made outside the pipeline). It touches protected paths: `scripts/select-exit-scripts.sh`, `scripts/run-changed-exit-scripts.sh`, `scripts/exit/**` (s249, s669, s759, s785, s1350, s1358 rewritten, `fixtures/s1350` removed, s1667 and s1668 added). Supersedes task #1671 (`# covers:` header lines on 905 scripts, a generator, a lint and `selection.conf`), which the owner rejected.

Decision: the daemon decides which exit scripts a run executes and hands the list to the runner as a file: `.mason/exit-selection.txt` in a snapshot (next to `.mason/changed-files.txt`, made in `remote::snapshot`), `MASON_EXIT_SELECTION_FILE` for a run on this machine (made where the suite or check is started, `exitcov::provide`). `scripts/select-exit-scripts.sh` no longer matches anything: it prints the file's scripts, every runnable script for `all` or when there is no file. Its stems, `-p <crate>`, `--test` and path matches are deleted. A run without the daemon's file runs everything and says so.

The rules (`exitcov::select`, a pure function of the map, the diff and texts):

1. A script that is new, or whose text changed apart from comments (whole-line comments, blank lines and trailing blanks, with here-document bodies kept as text), runs. A comment-only edit, such as a header line, does not.
2. A changed Rust source or test file selects the scripts whose measured function set holds a function the diff touched; where a hunk is not inside functions the map knows (a const, a field, a new function, an attribute) it selects every script that executed any line of the file. A file changed between the map's commit and the diff's base counts as unknown at function level.
3. Hunks that only add or remove `mod`/`use` declarations (with their `#[cfg]`/`#[path]`/`#[allow]` attributes), comments or blank lines select nothing.
4. A new file selects nothing by itself (its scripts run by rule 1, its callers changed in the same diff); a deleted file selects the scripts that ran or opened it.
5. A file a script opened (traced) selects that script, whatever the file is: docs, shell helpers, fixtures, config.
6. A root build input (`Cargo.toml`, `Cargo.lock`, `rust-toolchain*`, `.cargo/**`) selects every script; a crate's `Cargo.toml` or `build.rs` selects the scripts that executed or opened a file of that crate or of a crate that depends on it (read from the manifests).
7. No map, a stale one (over seven days) or one that has no entry for a script's current text: that script runs, and with no map all of them do.

Where it applies: a task's test step and agent checks (the suite `exit-scripts`, local, node or GitHub, sharded or not: every shard gets the same file), the landing `exit` tier over the batch's union (`exit-scripts-landing`), and the re-run of a check since its last green (`greenreuse::exit_scripts_to_run`, now map-based, with the task's own scripts and those that failed since). The nightly full run of every script is the existing full-test schedule: `[schedule.full-ci]` (`kind = "ci"`) dispatches `ci.yml`, whose `exit-scripts` job runs `scripts/run-exit-scripts.sh` over every script in ten shards. So a rule that is too narrow is found within a day without a new schedule. `MASON_EXIT_ONLY` (a check of a task whose testing the owner skipped) is unchanged.

From #1671 this keeps: the test step and checks run the task's own new and edited scripts plus the selected ones; the landing tier keeps selecting over the batch; the nightly full run. It does not take the `# covers:` lines, `gen-exit-covers.py`, `exit-covers.py`, `check-exit-covers.sh` or `selection.conf`: nothing is declared by hand, so nothing can go stale by hand.

Consequences: until the first map exists every task runs all 900-odd scripts (the daemon logs and the runner prints the reason); the parent builds it with `masond exitcov-request` after deploying. The measurement is as good as the scripts' own coverage: a script that never runs a function does not select on it, which is the point, and a behaviour that reaches code only through data the diff changes (a config a script reads is covered by rule 5; a function reached only through a changed callee in another file is covered because that file's hunk selects the callers' scripts) is the case to watch in the nightly full run.

See 1709: a develop-step check (an agent's `run_check`) no longer runs this selection, only the task's own exit scripts and the ones that were red for it; the test step and the landing batch still do.
