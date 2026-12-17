#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s385 exit test: short work runs while the machine drains for an exclusive request; nothing
# else passes it; suites record their times.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-store --test suite_times
echo "s385 OK"
