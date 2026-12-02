#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1519 exit test: a canceled task's agent is not started again and its slot is freed.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it -- cancel_no_relaunch::
echo "s1519 passed"
