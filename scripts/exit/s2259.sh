#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2259 exit test: llm-routing has a platform_reason and the client features check passes.
set -euo pipefail
cd "$(dirname "$0")/../.."
sed -n '/^\[feature.llm-routing\]/,/^$/p' clients/features.toml | grep -q '^platform_reason = ".\+"'
cargo run -q -p mason-conformance -- features clients/features.toml
echo "OK s2259"
