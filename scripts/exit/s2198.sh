#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2198 exit test: the mason project's suites map CI jobs, and a fake CI run whose mapped jobs
# succeeded pays a landed task's step:test debt, naming the run's commit.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
bash scripts/check-exit-guards.sh
grep -q '^Summary: ' docs/stages/s2198.md
test "$(grep -c '^ci_jobs = ' .mason/mason.toml)" -ge 6
cargo test -q -p mason-daemon --test it -- ci_jobs_pay
echo "s2198 OK"
