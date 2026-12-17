#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s303 exit test: a dropped device lease frees the device even if its fd was duplicated.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-devices
echo "s303 OK"
