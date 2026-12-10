#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2291 exit test: the repository's own .mason/release.toml parses and pins the mason train (decision 2066).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2291.md
test -f .mason/release.toml
cargo test -q -p mason-releases --test repo_release_toml
echo "OK s2291"
