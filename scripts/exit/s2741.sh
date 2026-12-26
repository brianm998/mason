#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2741 exit test: a card whose wait_for target landed is rewritten to a retry (decision 2516).
set -euo pipefail
cd "$(dirname "$0")/../.."
# The cargo shim (decision 2751) answers a `cargo test` from the cargo-workspace log without running
# it. This one reads a file the test writes, so this script's tests must really run.
unset MASON_CARGO_SHIM_LOG

out="$(mktemp)"
trap 'rm -f "$out"' EXIT
S2741_CARD_OUT="$out" cargo test -q -p mason-daemon --test it diagnose_stale_wait
if ! test -s "$out"; then
    echo "s2741: the test wrote no card to S2741_CARD_OUT (did it run?)" >&2
    exit 1
fi
# The recommended option's action only: other text of the card may name the old action.
if ! python3 -I -c '
import json, sys
action = json.dumps(json.load(open(sys.argv[1]))["options"][0]["action"])
if "wait_for" in action:
    sys.exit("s2741: the stored card still has a wait_for on a landed task: " + action)
' "$out"; then
    echo "s2741: the check of the stored card failed" >&2
    exit 1
fi
echo "OK s2741"
