#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2400 exit test: the per-tick pass count test counts only its own passes.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- one_pass_serves_every_waiter_per_tick readers_and_release_do_not_wait_for_a_blocked_lock_file_probe
echo "s2400: ok"
