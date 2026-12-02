#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1571 exit test (decision 1561): cargo-only.sh makes one cargo call per target selection.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1571.md
cargo test -q -p mason-daemon --test exit_runner_budget -- cargo_call grouped one_cargo_call
echo "OK s1571"
