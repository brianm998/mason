#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2042 exit test: coordinator_only names the remote = false override (decision 1817).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2042.md
cargo test -q -p mason-daemon --lib place::
echo "OK s2042"
