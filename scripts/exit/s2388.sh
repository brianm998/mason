#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2388 exit test: the test step runs the client parity check and clients/features.toml selects it.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2388.md
cargo test -q -p mason-conformance --test ci_gates the_test_step_runs_the_client_conformance_check
echo "s2388 passed"
