#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2168 exit test: the conformance features check passes on clients/features.toml.
set -euo pipefail
cd "$(dirname "$0")/../.."

out=$(cargo run -q -p mason-conformance -- features clients/features.toml 2>&1) || { echo "$out"; exit 1; }
if echo "$out" | grep -q 'problem'; then echo "$out"; exit 1; fi
cargo test -q -p mason-conformance
echo "OK s2168"
