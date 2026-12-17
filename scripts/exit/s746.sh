#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s746 exit test: the tests that were red only on GitHub's ubuntu-latest pass by name.
set -euo pipefail
cd "$(dirname "$0")/../.."

[ -f docs/decisions/0739-linux-green-cargo-workspace.md ] || { echo "s746: decision missing" >&2; exit 1; }
cargo test -q -p mason-pipeline --test remote_dispatch
echo "s746: ok"
