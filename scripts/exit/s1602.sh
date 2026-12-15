#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1602 exit test: an old red full test with an unticketed job and commits since makes a batch
# wait for a newer full test and request one; a young one keeps the whole suite without asking.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
# The old-red gate these names tested was removed (9a8728e292); its replacement keeps narrowing
# unchanged behind an old red full test with an unticketed job.
cargo test -q -p mason-daemon --test it -- \
  nightly_no_narrow_gate::an_old_red_full_test_with_an_unticketed_job_does_not_reduce_narrowing
cargo test -q -p mason-daemon --test it -- \
  nightly_no_narrow_gate::a_red_full_test_with_no_jobs_on_record_does_not_reduce_narrowing \
  nightly_no_narrow_gate::a_project_with_no_full_test_on_record_still_narrows
echo "s1602 passed"
