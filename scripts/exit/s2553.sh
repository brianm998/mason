#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2553 exit test: a Codex host refusal ends the step as an environment failure (decision 2328).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2553.md
for t in a_stderr_refusal_on_a_completed_turn_is_a_host_refusal \
  a_refusal_in_command_output_is_a_host_refusal \
  other_stderr_lines_keep_the_old_outcome; do
  out=$(cargo test -q -p mason-adapters --lib "$t" 2>&1) || { echo "$out"; exit 1; }
  echo "$out" | grep -q '1 passed' || { echo "missing test $t"; exit 1; }
done
out=$(cargo test -q -p mason-daemon --test it a_symlink_refusal_outranks 2>&1) || { echo "$out"; exit 1; }
echo "$out" | grep -q '1 passed' || { echo "missing daemon test"; exit 1; }
echo "OK s2553"
