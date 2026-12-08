#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2102 exit test: health proposals dedupe by finding family.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2102.md
cargo test -q -p mason-core --lib health::tests::family
cargo test -q -p mason-daemon --test it health_family
echo "OK s2102"
