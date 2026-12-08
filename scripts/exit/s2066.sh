#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2066 exit test (#2033): a daemon killed after a batch verified its union is started again; the
# batch that lands is the one that started (none abandoned) and the suite ran once per batch.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2066.md
out=$(cargo test -p mason-daemon --test it batch_reopen:: -- --test-threads 1 2>&1) || { echo "$out"; exit 1; }
echo "$out" | grep -q 'test result: ok. 1 passed'
echo "OK s2066"
