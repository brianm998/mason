#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1471 exit test: a batch kept whole until a newer full test asks the schedule for one, once per
# base tip, and says so in its note; an unticketed red asks for none.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-core --lib -- full_test::tests::
cargo test -q -p mason-daemon --test it -- \
  ci_schedule::a_red_with_no_jobs_on_record \
  ci_schedule::forming_a_batch_past_an_unrecorded_red \
  ci_schedule::a_batch_past_an_unticketed_red
echo "s1471 passed"
