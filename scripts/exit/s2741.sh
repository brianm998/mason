#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2741 exit test: a card whose wait_for target landed is rewritten to a retry (decision 2516).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2741.md
out="$(mktemp)"
trap 'rm -f "$out"' EXIT
S2741_CARD_OUT="$out" cargo test -q -p mason-daemon --test it diagnose_stale_wait
test -s "$out"
if grep -q 'wait_for' "$out"; then
    echo "the stored card still has a wait_for on a landed task" >&2
    exit 1
fi
echo "OK s2741"
