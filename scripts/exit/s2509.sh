#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2509 exit test: `fetch_ci` without a run finds runs by commit and job against a fake GitHub, and
# answers with a run number and job id that the next `fetch_ci {run, job}` call downloads. A batch-red
# reason carries each failed job's run and job.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it ci_lookup::
echo "s2509: ok"
