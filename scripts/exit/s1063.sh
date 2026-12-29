#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1063 exit test: the renamed 304 test is there; features check passes.
set -euo pipefail
cd "$(dirname "$0")/../.."
# s899 is lint rows now (s899_*, #3751).
grep -q 'fn a_304_changes_nothing_and_asks_for_nothing_more' crates/daemon/src/remote.rs
cargo run -q -p mason-conformance -- features clients/features.toml
echo "s1063 OK"
