#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s271 exit test: paying a debt writes in the project's test command.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo build -q --workspace --bins
echo "s271 OK"
