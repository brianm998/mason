#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Stage 2086 exit test: refine (#1749). With the fake agent scripted to return each verdict, an
# unclear issue ends needs_owner with an attention item, a clear one ends refined and approving
# it goes to developing without exploring, a big one ends split_proposed with its parts.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-adapter-api brief
cargo test -q -p mason-daemon --lib refine::
cargo test -q -p mason-daemon --test it refine::
echo "s2086 OK"
