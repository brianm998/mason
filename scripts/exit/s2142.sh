#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2142 exit test: hosts can create repositories (#2112); each crate runs at least one create_repo test.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2142.md
for c in mason-adapter-api mason-adapters; do
  out=$(cargo test -p "$c" create_repo 2>&1) || { echo "$out"; exit 1; }
  echo "$out" | grep -Eq 'test result: ok\. [1-9][0-9]* passed' || { echo "$out"; echo "no create_repo test ran in $c"; exit 1; }
done
echo "OK s2142"
