#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# The opencode hold test captures the limit hold itself, with no timing window (s1797).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it opencode_hold::
cargo fmt --all -- --check
