#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2138 exit test: the handoff stuck paths (task 2097): an answer enters the step's own state,
# explore returns are capped, a reviewer's question fails its step, recovery starts again after
# "no session started", and each wait_for dead end reaches recovery.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-engine --test handoff_stuck
cargo test -q -p mason-daemon --test it -- handoff_stuck
echo "s2138 ok"
