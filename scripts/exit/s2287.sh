#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2287 exit test: a narrowed landing batch keeps no --workspace in its command, build or
# dev_shard_command once {project_test} is filled, and a narrowed suite that still says
# --workspace with a -p group is refused.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT

cargo test -p mason-daemon --lib s2287_ 2>&1 | tee "$tmp/out" | grep -E 'test result|FAILED|panicked' || true
grep -q FAILED "$tmp/out" && { echo "tests failed" >&2; exit 1; }

need=(
  s2287_a_narrowed_batch_of_two_package_groups_has_no_workspace_after_the_fill
  s2287_a_narrowed_lib_group_has_no_workspace_after_the_fill
  s2287_a_narrowed_filtered_test_group_has_no_workspace_after_the_fill
  s2287_a_whole_suite_keeps_workspace_after_the_fill
  s2287_a_narrowed_suite_with_workspace_and_a_group_is_refused
)
for t in "${need[@]}"; do
  grep -qE "^test suites::narrow_batch_tests::${t} \.\.\. ok$" "$tmp/out" || { echo "did not run or did not pass: $t" >&2; exit 1; }
  echo "ok: $t"
done
echo "s2287 OK"
