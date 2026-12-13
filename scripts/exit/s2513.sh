#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2513 exit test: deny.toml has exactly one advisory ignore (RUSTSEC-2026-0620) with a
# non-empty reason, and the toolchain is not nightly (decision 2288).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2513.md
test "$(grep -c 'id = "' deny.toml)" = 1
grep -q 'id = "RUSTSEC-2026-0620"' deny.toml
grep -Eq 'id = "RUSTSEC-2026-0620", *reason = "[^"]+"' deny.toml
chan=$(sed -n 's/^channel *= *"\(.*\)"/\1/p' rust-toolchain.toml)
test -n "$chan"
case "$chan" in nightly*) echo "toolchain is nightly: $chan"; exit 1;; esac
echo "OK s2513"
