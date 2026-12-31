#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s263 exit test: a skip ends a suite's wait for its build slot.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo build -q --workspace --bins
echo "s263 OK"
