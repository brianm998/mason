#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1472 exit test: the develop prompt says a node's missing tool is the node's fault (decision 1462).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --lib prompts::tests::develop_carries_the_plan_and_the_failure_feedback
echo "OK s1472"
