<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2461: a run that could not reach the network is nobody's red

Status: accepted.

On 2026-12-13 a build node lost its internet for about 35 minutes. Every cargo call there failed
with `unable to update registry crates-io ... Could not resolve host: index.crates.io`. Landing
already parked its own lint check for that (`net::log_failure`), but the task test step and the
base check did not:

1. A task's failing check re-ran its failing tests at the base on the same node. They failed
   there for the same reason, so `suites::record_known_red` and `basecheck::excuse` recorded about
   25 entries in the known-red ledger and filed fix tasks; the storm brake filed one more for ten
   exit scripts. The ledger went past `known_red_max` and landing froze twice.
2. `suites::network_red` only looked at a run that named no failing test, and `log_failure` read
   only the last 40 lines. An exit-scripts run names every script it could not start as failing
   and prints `FAIL sNNN (not run: ...)` lines after the DNS lines, so neither matched.
3. After a daemon restart a test step was handed exit-scripts results its node jobs had produced
   during the outage; they were judged later, so the age of the results was no help. What counts
   is what the output says.

Decision:

- `net::tool_failure` finds a network failure that cargo, git or ssh themselves report
  (`unable to update registry`, `curl failed`, `fatal: unable to access`, `ssh: could not
  resolve`, ...) anywhere in a log, with the line that names the cause. A test that merely
  mentions a host never says what the tools say, so it is safe to ask of a run that names failing
  tests. `log_failure` uses it after its own look at the end of the log.
- A test step run that failed on its own and shows such a failure is handled before any rerun,
  excuse or ledger write, as `SuiteRun::Network`: waited for and run again, then failed outside
  the code (retried), never a red round of the task.
- A base run (`run_on_base`, `basecheck::run_at_base_in`) that shows it gives no answer, exactly
  as a run that did not finish: nothing is excused, no baseline is kept.
- `record_known_red` and `basecheck::record_red_with_errors` write nothing and file nothing, the
  storm brake included, when the output they are given shows it.
- Landing's own handling (`log_failure` on lint and build output) is unchanged.
