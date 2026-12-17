# 2776: a run on another OS than its suite's `runs_on` is not a result

SPDX-License-Identifier: GPL-3.0-or-later

Batches #1619 and #1621 (2026-12-15) read a green base run of `windows-check` that had run on
Ubuntu, and blamed the batch for develop's Windows break. `base_run_place` fixed the placement;
this makes a wrong-platform result impossible to use.

- `mason-run.yml` writes `os` (`RUNNER_OS`) and `arch` (`RUNNER_ARCH`) into `result.json`;
  `read_artifact` carries them into the run record and `Finished::platform`. Node runs report
  `macOS`. Old artifacts and sharded/cut runs report nothing: unknown, so today's behaviour.
- `suites::run::platform_matches` maps `windows-*`, `ubuntu-*`/`linux*`, `macos-*` to an OS
  (a matrix list matches any of its labels); no `runs_on` matches anything.
- `run_hosted_resuming` returns an error when the result's platform does not fit the suite
  placed. A base run (`run_on_base`, `run_new_tests_at_base`) then reads as not run at the base;
  a task's own suite run fails as infra. Never turns a result into a pass.

Not verified: the workflow change itself (no GitHub run was made); the reason reaches the log
(`warn`), not the batch verdict line.
