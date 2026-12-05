#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1638 exit test: the opencode adapter. A task lands through fake-opencode, and a 429 with a
# retry-after becomes an account hold that carries its reset. No network, no real CLI.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-adapters --lib opencode::
cargo test -q -p mason-adapters --test opencode
cargo test -q -p mason-daemon --test it opencode_hold::
echo "s1638 passed"
