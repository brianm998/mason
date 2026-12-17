#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
set -euo pipefail
cargo test -q -p mason-daemon --lib covmap:: -- --exact covmap::tests::ignored_pids_follow_build_tools_and_their_children
cargo test -q -p mason-daemon --lib covmap:: -- --exact covmap::tests::reads_by_build_tools_are_dropped_and_other_children_kept
