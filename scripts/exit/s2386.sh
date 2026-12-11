#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2386 exit test: the landing exit tier's suites join a batch's suites (decision 2161).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
out=$(cargo test -q -p mason-daemon --test it landing_exit_tier 2>&1) || { echo "$out"; exit 1; }
echo "$out" | grep -E '^test result' | tail -1
echo "s2386 OK"
