#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Land now / Force end a batch's wait for a runner unit (s2598, 2373).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it -- landing_owner_stop
echo "s2598: all checks passed"
