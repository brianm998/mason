#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2879 exit test: a suite's OS is matched to the node it runs on (decision 2632).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --lib -- --exact nodes::tests::a_windows_suite_is_never_covered_by_a_mac_node_and_a_macos_one_is
echo "OK s2879"
