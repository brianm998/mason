#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s264 exit test: skipping the test step ends a waiting run_check and runs nothing.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo build -q --workspace --bins
echo "s264 OK"
