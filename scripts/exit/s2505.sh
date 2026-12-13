#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2505 exit test: the kinds-row test builds its pre-step database from the kinds step itself,
# so steps appended later do not break it.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-store --test newer_schema
echo "s2505: ok"
