#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1731: a built, proven update is not replaced by a newer commit (#1964).
set -euo pipefail
cd "$(dirname "$0")/../.."
if grep -rq "update_replace" crates; then echo "update_replace is back"; exit 1; fi
cargo test -p mason-daemon --lib update_plan::
