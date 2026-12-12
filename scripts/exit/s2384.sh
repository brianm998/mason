#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2384 exit test: a zero cost right after a takeover keeps the gap; exit scripts weigh nothing.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2384.md
cargo test -q -p mason-daemon --lib update_plan::tests::zero_cost_right_after_a_takeover_still_waits_for_the_gap
cargo test -q -p mason-daemon --lib update_plan::tests::a_range_changing_only_exit_scripts_weighs_nothing
echo "OK s2384"
