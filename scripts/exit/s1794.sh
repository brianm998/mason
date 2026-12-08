#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1794 exit test: the updater waits only for batches that run, a promoting batch gets a grace,
# and a split's answer is settled before the batch yields (decision 1784).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1794.md
cargo test -q -p mason-daemon --lib a_promoting_batch_gets_a_bounded_grace_then_is_abandoned
cargo test -q -p mason-daemon --test it ghost_batch::
echo "OK s1794"
