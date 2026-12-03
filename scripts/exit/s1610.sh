#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1610 exit test (decision 1600): a landing batch whose CI reports no job is dispatched again
# once; the second look raises the outside alert, with no diagnosis.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1610.md
echo "== 1. the rule"
cargo test -q -p mason-core --lib -- ci_stuck::
echo "== 2. one re-dispatch, then the outside alert"
cargo test -q -p mason-daemon --test it -- ci_stuck::a_run_with_no_job
echo "== 3. the outside key starts no diagnosis"
cargo test -q -p mason-daemon --lib -- a_stuck_alert_key_names_its_project_and_batch
echo "OK s1610"
