#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2563 exit test: the gate-file copies build and pass their tests (Unix-only calls are cfg-gated).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-daemon --lib gates
echo "s2563 ok"
