#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2096 exit test: a develop agent's diagnostic run_check of a suite not bound to development
# runs it filtered and returns its output, and the test step still runs the suite.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2096.md
cargo test -q -p mason-daemon --test it run_check_diagnostic
cargo test -q -p mason-adapter-api run_check
echo "OK s2096"
