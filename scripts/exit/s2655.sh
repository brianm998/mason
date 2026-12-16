#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2655 exit test: config_census fails a reason-less new name and passes on this tree (decision 2430).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2655.md
grep -q 'docs/config/census' crates/daemon/src/protect.rs
cargo test -q -p mason-daemon --test it config_census
echo "OK s2655"
