#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1616 exit test (#1619): a known-red `build` entry is reopened only by a real failure and is
# lifted by a later whole green run of the suite.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --lib ledger_reopen_tests
cargo test -q -p mason-daemon --lib baselift::tests::a_later_whole_green_run
echo "s1616 passed"
