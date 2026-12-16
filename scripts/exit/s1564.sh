#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1564 exit test: the update advice and its why text.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --lib update_plan::tests::advice_follows_the_changed_paths
cargo test -q -p mason-daemon --lib update_plan::tests::the_why_names_tasks_schemas_and_failures
cargo test -q -p mason-daemon --lib update_plan::tests::the_cycle_is_empty_when_auto_is_off
echo "OK s1564"
