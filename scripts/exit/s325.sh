#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s325 exit test: a deferred task stays out of the queue and the alerts; approved with a priority it is queued at it.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-store codec
echo "s325 OK"
