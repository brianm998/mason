#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2158 exit test: the ReelVault rehearsal finds the hand list and links the two tasks; the
# engine conforms to the ReelVault history fixture (decision 1933).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2158.md
f=docs/releases/pilots/reelvault.md
test -f "$f"
grep -q 'fixed (reelvault #1680)' "$f"
grep -q 'fixed (reelvault #1681)' "$f"
grep -q 'Live-run steps' "$f"
cargo test -q -p mason-releases --test rehearsal
cargo test -q -p mason-releases --test conformance
echo "OK s2158"
