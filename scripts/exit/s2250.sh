#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2250 exit test: the task health badge. The daemon shows `quiet` in TASK_GRAPH and the task row
# for a record past its stale_after_ms, and a TaskBadge round-trips through the protocol.
set -uo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it task_badge:: || { echo "s2250: integration test failed"; exit 1; }
cargo test -q -p mason-protocol task_badge_round_trips || { echo "s2250: round trip failed"; exit 1; }
cargo test -q -p mason-core task_badge || { echo "s2250: badge tests failed"; exit 1; }
grep -q 'feature.task-health-badge' clients/features.toml || { echo "s2250: feature missing"; exit 1; }
echo "s2250 passed"
