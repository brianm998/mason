#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2075 exit test: providers-page (android todo) has an android_reason and the feature check passes.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2075.md
awk '/^\[feature.providers-page\]/{f=1;next} /^\[/{f=0} f' clients/features.toml | grep -q '^android_reason = ".\+"'
cargo run -q -p mason-conformance -- features clients/features.toml
echo "OK s2075"
