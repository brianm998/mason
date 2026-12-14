#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2776: the abandonment note names the actual reason.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^Summary: ' docs/stages/s2776.md
grep -q 'SKIPPED' crates/daemon/src/reopen.rs
! grep -q 'stacked, forced, or an older daemon' crates/daemon/src/reopen.rs
echo "OK s2776"
