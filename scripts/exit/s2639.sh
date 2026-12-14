#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2639 exit test: a known-red ledger re-run owed after a restart runs once and lifts its entry;
# a freeze over the ceiling with a still-red entry starts a fix that the freeze names.
set -euo pipefail
cd "$(dirname "$0")/../.."
run() { out=$("$@" 2>&1) || { echo "$out" >&2; exit 1; }; echo "$out" | grep -E '^test result' | tail -3; }
run cargo test -q -p mason-daemon --test it -- ledger_rerun_durable
echo "s2639 OK"
