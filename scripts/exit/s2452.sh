#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2452 exit test: a landing round does not count not-run scripts as failures (decision 2227).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2452.md
cargo test -q -p mason-daemon --lib not_run_split_tests
echo "OK s2452"
