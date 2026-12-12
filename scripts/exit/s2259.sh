#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2259 exit test: llm-routing (android todo) has an android_reason and the client features check passes.
set -euo pipefail
cd "$(dirname "$0")/../.."
sed -n '/^\[feature.llm-routing\]/,/^$/p' clients/features.toml | grep -q '^android_reason = ".\+"'
cargo run -q -p mason-conformance -- features clients/features.toml
echo "OK s2259"
