#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2887 exit test: the world phase lines are off unless asked, in order, and in the collector's format.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it -- --exact world_phases::off_writes_nothing
cargo test -q -p mason-daemon --test it -- --exact world_phases::scratch_phases_in_order
cargo test -q -p mason-daemon --test it -- --exact world_phases::line_format
echo "s2887 OK"
