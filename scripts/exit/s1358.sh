#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1358 exit test (#1283): a check re-runs only what changed since the task's last green.
#   (a) the selector reads a list of changed paths from MASON_EXIT_CHANGED_FILE: a changed exit
#       script selects itself, an unrelated path selects nothing;
#   (b) the green record's helpers (tree diff, own scripts, failed names, carry decision) hold.
# Outcomes only, no timing assertions.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1358.md
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
printf 'scripts/exit/s1358.sh\n' > "$tmp/own"
got=$(MASON_EXIT_CHANGED_FILE="$tmp/own" bash scripts/select-exit-scripts.sh)
echo "$got" | grep -qx 'scripts/exit/s1358.sh' || { echo "s1358 FAIL: own script not selected: $got" >&2; exit 1; }
printf 'docs/readme-unrelated.md\n' > "$tmp/none"
got=$(MASON_EXIT_CHANGED_FILE="$tmp/none" bash scripts/select-exit-scripts.sh)
[ -z "$got" ] || { echo "s1358 FAIL: docs path selected scripts: $got" >&2; exit 1; }

cargo test -q -p mason-daemon --lib greenreuse::
echo "OK s1358"
