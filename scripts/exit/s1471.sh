#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1471 exit test: the full-test schedule's own tests, and (since the narrowing no longer depends on
# the last full test) a red, old, job-less or absent full test leaves a batch narrowed and asks for
# no newer one. The ci_schedule:: tests of the old whole-until-newer path were removed with that path.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-core --lib -- full_test::tests::
cargo test -q -p mason-daemon --test it -- \
  nightly_no_narrow_gate::an_old_red_full_test_with_an_unticketed_job_does_not_reduce_narrowing \
  nightly_no_narrow_gate::a_red_full_test_with_no_jobs_on_record_does_not_reduce_narrowing \
  nightly_no_narrow_gate::a_project_with_no_full_test_on_record_still_narrows
echo "s1471 passed"
