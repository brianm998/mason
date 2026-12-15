#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2652 exit test (decision 2427): a landing whose CI run finished while the verdict is held
# Pending raises the `ci-held` alert with the verdict's reason, shows the run's jobs as finished,
# and the re-dispatch note does not claim the trigger was dropped; a deferred task says it waits.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2652.md
echo "== 1. the progress record: a heartbeat is not fresh data"
cargo test -q -p mason-core --lib -- heartbeat_tests::
echo "== 2. the verdict's reason (recorded GitHub responses)"
cargo test -q -p mason-adapters --test github -- held finished
echo "== 3. the alert, the finished counts, the note, the deferred message"
cargo test -q -p mason-daemon --test it -- ci_held::
echo "OK s2652"
