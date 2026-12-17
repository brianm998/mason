#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s337 exit test: a failed task can be canceled, and revived afterwards.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-engine --test matrix
echo "s337 OK"
