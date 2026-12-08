#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2140 exit test: a takeover's drain does not wait for GitHub or node runs and does not hold
# new checks and suites at the door.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it -- takeover_survivors
echo "s2140 passed"
