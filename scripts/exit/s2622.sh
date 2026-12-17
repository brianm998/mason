#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2622 exit test: self-test output goes to a file; migrations run in one transaction (decision 2397).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-store --lib failing_step_rolls_everything_back
cargo test -q -p mason-daemon --lib a_selftest_with_huge_output
echo "OK s2622"
