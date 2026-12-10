#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2231 exit test (task #2197): a self-update failing on an away host raises an owner alert.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2231.md
grep -q 'crate::update_plan::alerts(d)' crates/daemon/src/attention.rs

out=$(cargo test -p mason-daemon --lib -- update_plan::tests::update_retry_alert 2>&1) || { echo "$out"; exit 1; }
echo "$out"
for t in update_retry_alert_after_three_tries_names_target_and_reason update_retry_alert_clears_on_success_real_failure_or_newer_target; do
  echo "$out" | grep -q "$t \.\.\. ok" || { echo "$t missing from the run"; exit 1; }
done
echo "OK s2231"
