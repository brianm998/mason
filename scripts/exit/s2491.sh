#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2491 exit test: an unmapped it module runs its module, an unmapped main.rs runs whole.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- affected::tests::an_unmapped_it_module
echo "s2491 passed"
