#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# The coverage map job keeps partial work, reuses unchanged entries, prints progress, backs off
# after a failure, never runs two at once and alerts after repeated failures (s1615).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --lib covmap::
