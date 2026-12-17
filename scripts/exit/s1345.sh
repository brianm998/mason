#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1345 exit test: two run ids sample different crash boundaries, and MASON_CRASH_ALL=1 picks all.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it crash_sample_tests
echo "s1345: crash-boundary sampling green"
