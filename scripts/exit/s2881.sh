#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2881 exit test: infrastructure failures of a suite end as no result, not a red round, and an
# environmental wait is bounded by `env_wait`.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- infra_no_result_tests
test -f docs/decisions/2634-infrastructure-failures-are-no-result.md
echo "s2881 OK"
