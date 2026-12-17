#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2091: a landing queued to land is judged by stuck:landing-queue, not stuck:task/stuck:long.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -p mason-core health
