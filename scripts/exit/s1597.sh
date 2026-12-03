#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1597 exit test: a failure is shown to the agent while a second script is still blocked.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1597.md
cargo test -q -p mason-daemon early_red
echo "OK s1597"
