#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2597 exit test (#2524): nine MASON drafts and one foreign draft on the fake provider; a tenth
# build ends ready with keep = 8 and exactly the two oldest MASON drafts and their tags go.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2597.md
cargo test -q -p mason-releases --lib -- drafts::
cargo test -q -p mason-daemon --test it draft_cap:: -- --test-threads 1
echo "OK s2597"
