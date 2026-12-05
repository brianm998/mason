#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1653 exit test: the hang classifier and the recovery tests (task 1675).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1653.md
cargo test -q -p mason-daemon --lib hangs::
out=$(cargo test -p mason-daemon --test it recovery:: 2>&1)
echo "$out" | tail -5
echo "$out" | grep -q 'test result: ok'
echo "OK s1653"
