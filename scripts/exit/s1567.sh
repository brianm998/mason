#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1567 exit test: store migrations match the lock and a 6283c0b43-shaped database migrates.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1567.md
cargo test -q -p mason-store --test migration_lock
echo "OK s1567"
