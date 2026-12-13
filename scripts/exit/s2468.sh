#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2468 exit test: the file-hold tests for explored task bodies exist and pass.
set -euo pipefail
cd "$(dirname "$0")/../.."
out=$(cargo test -p mason-daemon file_hold:: 2>&1) || { echo "$out"; exit 1; }
echo "$out"
for t in only_change_tests_and_exit_test_count no_recognised_headings_keeps_the_body_minus_trust; do
  echo "$out" | grep -q "file_hold::tests::$t ... ok" || { echo "missing or red: $t"; exit 1; }
done
echo "OK s2468"
