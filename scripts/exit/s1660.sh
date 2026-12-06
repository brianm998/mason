#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1660 exit test (decision 1650): a CI job queued behind a full runner pool is a wait, not a
# diagnosis; the batch lands green when it runs.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1660.md
echo "== 1. the rule"
cargo test -q -p mason-core --lib -- ci_stuck::
echo "== 2. full pool: outside alert naming the pool, no diagnosis, lands green"
cargo test -q -p mason-daemon --test it -- ci_stuck::a_last_job_queued
echo "OK s1660"
