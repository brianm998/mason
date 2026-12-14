#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2699 exit test (decision 2474): a base-CI freeze whose named fix task was canceled does not stay
# pinned to it: the watch takes up an open task that names the job, or files a new fix, or lifts
# when the job is green.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^# s2699' docs/stages/s2699.md
cargo test -q -p mason-core --lib canceled_ticket
cargo test -q -p mason-daemon --test it ci_freeze_dead_fix::
echo "OK s2699"
