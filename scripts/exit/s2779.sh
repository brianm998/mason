#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2779: a check no runner can take waits, bounded, before it is an outage.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^Summary: ' docs/stages/s2779.md
cargo test -p mason-daemon --lib no_runner_wait_is_bounded
echo "OK s2779"
