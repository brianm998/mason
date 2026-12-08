#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2095 exit test: a step or all-tests skip leaves fmt and clippy running (decision 1870).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2095.md
cargo test -q -p mason-definition keep_on_skip
cargo test -q -p mason-daemon --test it skip_keeps_cheap
echo "OK s2095"
