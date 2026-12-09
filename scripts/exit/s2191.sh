#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2191 exit test: `mason new` loop tests pass, and docs/new-project.md exists and is linked.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2191.md
test -f docs/new-project.md
grep -q 'new-project.md' docs/owner-chat.md
grep -q 'new-project.md' README.md
cargo test -q -p mason-pipeline --bin mason new::tests
echo "OK s2191"
