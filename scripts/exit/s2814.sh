#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2814 exit test: lease ids carry a boot epoch; the decision and stage note exist.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q 'set_epoch' crates/scheduler/src/ledger.rs
grep -q 'lease_close_external' crates/daemon/src/http/resources.rs
grep -q 'stale_epoch' crates/cli/src/resources.rs
test -f docs/decisions/2570-lease-boot-epoch.md
test -f docs/stages/s2814.md
bash scripts/check-spdx.sh
echo "s2814 ok"
