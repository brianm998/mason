#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2647 exit test: every live GitHub piece of a batch or a task has a link (decision 2422).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2647.md
out=$(cargo test -q -p mason-daemon --test it github_links 2>&1) || { echo "$out"; exit 1; }
echo "$out" | grep -E '^test result' | tail -1
out=$(cargo test -q -p mason-daemon --lib github_links 2>&1) || { echo "$out"; exit 1; }
echo "$out" | grep -E '^test result' | tail -1
echo "OK s2647"
