#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2506 exit test: a build that fails before the store opens is never marked healthy, is rolled
# back by the short rule, and does not come back after c1 crashes; the pure rules (milestones,
# long window, roll_back_to) are unit-tested.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- update::tests::healthy_waits update::tests::five_unclean update::tests::decide_never_rolls update::tests::a_rollback_leaves update::tests::the_last_milestone
cargo test -q -p mason-daemon --test it rollback_health::
echo "s2506: ok"
