#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2512 exit test: a node build job never carries the configured [update] build (decision 2287).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2512.md
cargo test -q -p mason-daemon --lib the_jobs_ask_for_the_builds_the_local_ones_make
echo "OK s2512"
