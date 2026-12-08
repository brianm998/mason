#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2073 exit test (#1700): plan members are landed on a scratch project with the fake provider;
# landing some only moves the progress, a cancelled member raises one card, and exactly one build
# starts, when the last member lands (or when the owner answers build).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2073.md
test -f docs/decisions/1848-release-plans.md
out=$(cargo test -q -p mason-daemon --test it release_plans::exit_ -- --test-threads 1 2>&1) || { echo "$out"; exit 1; }
echo "$out" | grep -q 'test result: ok. 11 passed'
echo "OK s2073"
