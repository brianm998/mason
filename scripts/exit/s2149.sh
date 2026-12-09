#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2149 exit test: feature.intake carries a platform_reason and the parity check passes (decision 1924).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2149.md
sed -n '/^\[feature.intake\]/,/^$/p' clients/features.toml | grep -q '^platform_reason = ".\+"'
cargo run -q -p mason-conformance -- features clients/features.toml
echo "OK s2149"
