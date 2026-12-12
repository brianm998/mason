#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2534 exit test (#2587): landing keeps the registered checkout's base branch current. Two
# commits land through the direct lander against a bare remote and the checkout's base equals the
# remote's tip; a local commit added to the checkout is then kept, not moved, by the next landing.
# The sync's own cases (behind, checked out, untracked file, tracked edit, diverged) run with them.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-landing --test local_base
cargo test -q -p mason-daemon --test it local_base_sync::
echo "s2534: ok"
