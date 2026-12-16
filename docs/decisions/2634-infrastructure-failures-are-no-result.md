# 2634: infrastructure failures end as no result; environmental waits are bounded

Decision (owner, 2026-12-15): an error must never stop the pipeline and never become a red round
charged to the change. An unknown ends as "no result (infrastructure)".

- A hosted run that errors is classified (`host_error`): the daemon stopping or `Detached` is
  `SuiteRun::Gone`; an environmental error waits; every other error (host lost twice, spawn
  failure, lease error, unreadable log) is `SuiteRun::Network` with the `INFRA_MARK` line, which
  `run_once` ends with `FailCause::CheckNoResult`. No red verdict, no round used.
- `run_build_once` classifies the same way; environmental build errors wait in `run_build`.
- The suite loop deletes `results_file` only when it is not re-attaching to a host; the rerun
  does the same (a host dir with `host.kv` is kept).
- The immediate rerun returns `Rerun::{Ran, Unclear, Gone, Infra}`. `Infra` ends the round as no
  result; failures are never counted persistent for a rerun that did not run.
- `cfg.env_wait` (default 2 h, `--env-wait-ms`) bounds a suite's or build's environmental wait.
