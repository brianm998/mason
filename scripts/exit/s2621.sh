#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2621: the store has a known-full state, and a failed append no longer replays the log.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'StoreError::Full' crates/store/src/lib.rs
grep -q 'FULL_PROBE_INTERVAL_MS' crates/store/src/lib.rs
! grep -q 'replay after a failed append' crates/store/src/lib.rs
test -f crates/daemon/tests/it/store_full.rs
grep -Fxq 'mason_it_modules::it_modules!();' crates/daemon/tests/it/main.rs
echo "s2621 ok"
