#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1358 exit test (#1283, rewritten for decision 1658): a check re-runs only what changed since the
# task's last green.
#   (a) the selector prints the scripts of the selection file the daemon made, every script for
#       `all` or without a file, and no script for a selection that holds none;
#   (b) the green record's helpers (tree diff, own scripts, failed names, carry decision) hold.
# Outcomes only, no timing assertions.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1358.md
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
printf '# exit-scripts: 1 of 9 scripts selected\nscripts/exit/s1358.sh\n' > "$tmp/own"
got=$(MASON_EXIT_SELECTION_FILE="$tmp/own" bash scripts/select-exit-scripts.sh 2>/dev/null)
[ "$got" = 'scripts/exit/s1358.sh' ] || { echo "s1358 FAIL: the selection file's script was not the only one printed: $got" >&2; exit 1; }
printf '# exit-scripts: 0 of 9 scripts selected\n' > "$tmp/none"
got=$(MASON_EXIT_SELECTION_FILE="$tmp/none" bash scripts/select-exit-scripts.sh 2>/dev/null)
[ -z "$got" ] || { echo "s1358 FAIL: an empty selection printed scripts: $got" >&2; exit 1; }
printf 'all\n' > "$tmp/all"
got=$(MASON_EXIT_SELECTION_FILE="$tmp/all" bash scripts/select-exit-scripts.sh 2>/dev/null)
echo "$got" | grep -qx 'scripts/exit/s1358.sh' && [ "$(echo "$got" | wc -l)" -gt 100 ] || { echo "s1358 FAIL: all did not print every script" >&2; exit 1; }

cargo test -q -p mason-daemon --lib greenreuse::
echo "OK s1358"
