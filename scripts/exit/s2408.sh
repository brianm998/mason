#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2408 exit test: the stage note names every nightly-red script it handled and the decision exists.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q '^Summary: ' docs/stages/s2408.md
for s in s2044 s703 s203 s26 s1576 s2075 s2259 s1687; do
  grep -q "| $s" docs/stages/s2408.md || { echo "FAILED: $s is not in the stage note" >&2; exit 1; }
done
test -f docs/decisions/2183-nightly-red-exit-scripts.md
echo "OK s2408"
