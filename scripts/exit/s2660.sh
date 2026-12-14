#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2660 exit test: a step that exports MASON_TESTS_ALREADY_RAN=1 does not turn the tests off.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2660.md
MASON_TESTS_ALREADY_RAN=1 cargo test -q -p mason-step-host --test host pinned_gate_variables_are_removed
echo "OK s2660"
