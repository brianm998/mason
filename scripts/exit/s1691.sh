#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1691 exit test: build/unit checks are placed on a warm host before GitHub (placement tests).
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^Summary: ' docs/stages/s1691.md
cargo test -q -p mason-daemon --lib -- place::tests::a_build_check place::tests::a_held_machine place::tests::remote_mode_sends place::tests::a_run_that_is_no_build place::tests::the_last_warm_node
echo "s1691 passed"
