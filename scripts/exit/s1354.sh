#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1354 exit test: the seed rule files are mapped in [impact].
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q '^".mason/rules/\*\*" = \["cargo-workspace"\]' .mason/mason.toml
cargo test -q -p mason-pipeline --bin mason definition::tests
