#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1565 exit test (decision 1555): a host held for approval is not a silent host.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1565.md
cargo test -q -p mason-core a_silent_host_held_for_approval_is_not_stuck
echo "OK s1565"
