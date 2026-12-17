#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2131 exit test: owner corrections are kept in the store and all of them since the last
# review reach the review's corrections.json.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it owner_corrections::
