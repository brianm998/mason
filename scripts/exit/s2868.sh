#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2868 exit test (task 2919): recovery sessions take the routed account's provider for their
# model and ladder.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- jobs::session_agent_tests
echo "s2868 passed"
