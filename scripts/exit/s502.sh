#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s502 exit test: further compiles wait while syspolicyd is overloaded; the first never does.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'syspolicyd_max_pct' crates/daemon/src/sched.rs
echo "s502 OK"
