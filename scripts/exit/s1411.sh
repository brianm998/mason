#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1411 exit test: the batch that turned the base red is named, proven and reverted, and only
# then: the decision's rules, the `[watch.ci]` keys and their defaults, and a reopened task.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --lib revert_blame::
cargo test -q -p mason-definition --lib watch_ci_auto_revert_is_off_and_dry_run_by_default
cargo test -q -p mason-engine --test matrix
echo "OK s1411"
