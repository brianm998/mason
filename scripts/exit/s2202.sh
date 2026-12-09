#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The codec test derives its variant set: no literal count remains.
set -eu
cd "$(dirname "$0")/../.."
if grep -n 'kinds.len(), [0-9]' crates/store/src/codec.rs; then
  echo "literal EventKind count is back" >&2; exit 1
fi
grep -q 'variants_without_sample' crates/store/src/codec.rs
