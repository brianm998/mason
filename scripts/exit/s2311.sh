#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2311 exit test: plain -p groups of a narrowed pick fold into one cargo invocation (run and
# build), and a landing batch whose whole-package groups cover every workspace member runs whole.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT

cargo test -p mason-daemon --lib s2311_ 2>&1 | tee "$tmp/out" | grep -E 'test result|FAILED|panicked' || true
grep -q FAILED "$tmp/out" && { echo "tests failed" >&2; exit 1; }

need=(
  scope::tests::s2311_expand_folds_plain_package_groups_into_one_run
  scope::tests::s2311_expand_build_folds_plain_package_groups_into_one_no_run
  scope::tests::s2311_only_name_only_groups_are_plain
  scope::tests::s2311_member_names_are_the_workspace_members
  suites::narrow::narrow_batch_tests::s2311_a_batch_touching_every_members_manifest_runs_whole
  suites::narrow::narrow_batch_tests::s2311_a_batch_of_two_of_three_crates_runs_them_in_one_command
)
for t in "${need[@]}"; do
  grep -qE "^test ${t} \.\.\. ok$" "$tmp/out" || { echo "did not run or did not pass: $t" >&2; exit 1; }
  echo "ok: $t"
done
echo "s2311 OK"
