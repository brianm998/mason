#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2956 exit test: automatic updates are held while express is on (decision 2708).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --test it -- express_update_hold::
echo "OK s2956"
