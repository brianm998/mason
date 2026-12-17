#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1223 exit test: Add Project resolves the agent binary and tokens as the daemon sees them.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-onboard
cargo test -q -p mason-daemon --test it onboarding
echo "OK s1223"
