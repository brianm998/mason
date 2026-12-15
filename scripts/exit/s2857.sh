#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Two fake landing batches and the real CLI after restarting the daemon.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it landing_suite_scope::
echo "OK s2857"
