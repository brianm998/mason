#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# A batch lands after both remote placement options initially have no room.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it landing_env_wait::lint_lands_after_two_placements_find_no_room
