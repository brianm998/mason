#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2810 exit test: a lint compile error is blamed by its cause, and a blame the next round
# disproves is dropped.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --lib -- blame_by_cause
cargo test -q -p mason-daemon --test it -- lint_blame_by_cause::
echo "s2810: all checks passed"
