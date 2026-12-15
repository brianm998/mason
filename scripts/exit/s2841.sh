#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2841 exit test: a coordinator that only coordinates asks a node for the monitor build even with a
# free local slot (never with build_on_nodes = never), and a failed local build names the compiler gap.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- node_build::tests::a_coordinator_that_only_coordinates monitor_inplace::tests::gap_is_named monitor_inplace::tests::proof_round_trips monitor_inplace::tests::local_version node_serve::tests::swift_version
echo "s2841 passed"
