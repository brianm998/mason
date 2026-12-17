#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2619 exit test: the state log, the TIMELINE view, and `mason task show`'s "states:" block.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-engine --test state_log
cargo test -q -p mason-daemon --test it timeline::
cargo test -q -p mason-daemon --lib timeline_view
echo "OK s2619"
