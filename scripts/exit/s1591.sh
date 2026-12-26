#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1591 (#1608): the base-red probe is placed as the task's own suite is, so on a remote project
# it goes out and no `-bp` step host starts here.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q 'who.place(&at_base)' crates/daemon/src/suites/judge/base_red.rs
cargo test -p mason-daemon --test it base_probe_placement
echo "RESULT s1591: the base probe follows the placement mode; a remote probe starts no local host $(date +%F)"
