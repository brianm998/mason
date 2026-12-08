#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2123 exit test: a failure that recovery is handling raises no alert until its card or hand-off
# exists, and circling is informational while a repeat session runs or ran.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^Summary: ' docs/stages/s2123.md
cargo test -q -p mason-daemon --test it quiet_alerts::
echo "OK s2123"
