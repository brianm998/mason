#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2152 exit test: the takeover_drain tests follow the shipped survivor rule (#1915).
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it -- takeover_drain
echo "s2152 passed"
