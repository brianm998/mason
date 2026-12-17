#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1798 exit test: the weekly-cap proposals test passes.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --test it proposals::a_blocking_filing_the_weekly_cap
cargo test -q -p mason-daemon --test it proposals::
echo "OK s1798"
