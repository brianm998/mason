#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1733 exit test: steps on two fake accounts give each its own measured figures, and
# `mason provider stats` shows them beside the owner-given tier and speed.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --lib provider_stats
cargo test -q -p mason-store --test migration_lock
echo "OK s1733"
