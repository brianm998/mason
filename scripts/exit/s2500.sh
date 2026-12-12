#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2500 exit test (#2380): suite commands name their gate scripts through MASON_GATES, the gate
# globs are declared, and the scripts find the repository by the working directory.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'gates' crates/testing/src/model.rs || { echo "no Testing::gates" >&2; exit 1; }
if grep -nE '^(command|dev_command|shard_command|dev_shard_command) = .*(bash|python3 -I) scripts/' .mason/mason.toml; then
  echo "a suite command runs a gate script from the worktree" >&2
  exit 1
fi
for f in scripts/build-suite.sh scripts/clippy-suite.sh; do
  grep -q 'git rev-parse --show-toplevel' "$f" || { echo "$f finds the repository by \$0" >&2; exit 1; }
done
echo "s2500 OK"
