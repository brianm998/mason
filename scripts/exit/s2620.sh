#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2620 exit test: backups are kept by count, pruned after a healthy takeover, and quick_check runs first.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q 'pub fn prune_selection' crates/daemon/src/update.rs || { echo "FAIL: no prune_selection" >&2; exit 1; }
grep -q 'quick_check' crates/daemon/src/update.rs || { echo "FAIL: update does not quick_check" >&2; exit 1; }
grep -q 'prune_backups' crates/daemon/src/update.rs || { echo "FAIL: nothing prunes" >&2; exit 1; }
{ test -f crates/daemon/tests/it/backup_prune.rs &&
  grep -Fxq 'mason_it_modules::it_modules!();' crates/daemon/tests/it/main.rs; } || { echo "FAIL: it module not listed" >&2; exit 1; }
grep -q 'fn quick_check' crates/store/src/lib.rs || { echo "FAIL: store has no quick_check" >&2; exit 1; }
echo "s2620 OK"
