#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2389 exit test: placement keeps an unapproved workflow edit off GitHub (node, else wait).
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -p mason-daemon --lib workflow_edit_tests
echo "s2389 ok"
