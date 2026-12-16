#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2555 exit test (#2565): the batch-reopen-split test keeps its marker in a fresh unique temp
# directory, so a stale file from an earlier run with the same pid cannot make it flake.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -p mason-daemon --test it batch_reopen_split::
echo "s2555: ok"
