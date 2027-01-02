<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4786: tests that are flaky under load run alone

Approved by the owner on 2027-01-01 (task 5051).

## Rule

- A test of a cargo suite (its command is `scripts/test-shard.py`) that reaches the flaky
  threshold (three tasks or base commits within seven days, seen passing, not first flaky on its
  own change) goes on the project's runs-alone list, not into quarantine. Each counted sighting is
  already a red that passed when run again by name, which is what "passes alone" means here.
- A run of that suite leaves the listed tests out of its parallel pass and runs them afterwards
  with `--test-threads=1`. A listed test that fails still fails the run.
- The nightly run keeps listed tests in its parallel pass. 20 passes there take a test off the
  list; another flaky sighting starts the count again.
- Landing files a single-test "flaky:" task only for a test that also failed alone within seven
  days (every attempt of the base red check). Other landing flakes are recorded and nothing is
  filed.
- The nightly review files, at most once a week and while none is open, one task naming the five
  tests with the most sightings.
- Every other test (other suites, plain test steps) is quarantined as before. The owner's
  quarantine and rows already quarantined are unchanged.

## Trade-offs

- The nightly keeps listed tests in parallel because leaving them out would leave no parallel
  passes to count.
- The list is passed as `MASON_SERIAL_TESTS` inside the suite's command, so a node and a GitHub
  runner get it without a new field in the run request.
- A run with a second pass is not resumed after a lost host: a finished executable may still owe
  its alone tests.
- The list is kept in the store's `meta` table; no migration.
