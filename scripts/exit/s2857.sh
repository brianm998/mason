#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Two fake landing batches, and the CLI's lines for them.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it landing_suite_scope::
cargo test -q -p mason-pipeline batch_lines
echo "OK s2857"
