#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s429 exit test: the audit reads other files only when a line is missing; a skipped batch is rebuilt, not re-tested.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-landing --test audit
echo "s429 OK"
