#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2108 exit test (#2085): refiling a rejected proposal is refused with the "rejected" wording.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2108.md
test -f docs/decisions/1883-rejected-refile-says-rejected.md
out=$(cargo test -q -p mason-daemon --test it proposals::the_owner_approves_rejects_and_edits_only_while_it_waits 2>&1) || { echo "$out"; exit 1; }
echo "$out" | grep -q 'test result: ok. 1 passed'
echo "OK s2108"
