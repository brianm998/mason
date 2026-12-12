#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2427 exit test: the widened protected list and the append-only landing check (decision 2202).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2427.md
grep -q 'append_only = \["crates/store/migrations.lock"\]' .mason/landing.toml
cargo test -q -p mason-daemon --lib protect::tests
cargo test -q -p mason-landing --lib appendonly
cargo test -q -p mason-daemon --test it append_only
echo "OK s2427"
