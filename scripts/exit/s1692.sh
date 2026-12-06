#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1692 exit test (#1735): a landing configuration the running build refuses holds MASON's own
# landing queue and makes the update urgent; elsewhere, and with no newer build, it fails as before.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || { echo "s1692 OK (ran in cargo test)"; exit 0; }
out=$(cargo test -q -p mason-daemon --lib update_plan 2>&1) || { echo "$out" >&2; exit 1; }
for t in a_refused_base_config_with_a_newer_build_holds_and_is_urgent \
         a_refused_config_with_no_newer_build_or_no_self_fails_as_before \
         a_readable_config_is_not_urgent; do
  cargo test -q -p mason-daemon --lib "$t" 2>&1 | grep -q 'test result: ok. 1 passed' \
    || { echo "FAILED: $t" >&2; exit 1; }
done
echo "s1692 OK"
