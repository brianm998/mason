#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2170 exit test: the LANDED view (grouping unit tests, and the view over the socket).
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib landed_view::
cargo test -q -p mason-daemon --test it landed::
echo "OK s2170"
