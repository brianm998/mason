#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2039 exit test: a landing batch red only on lint is split with lint alone. The integration
# test records every suite run; it asserts the test suite ran once (the survivors' own
# verification), never during the split, and that a test-suite red still splits with full suites.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -p mason-daemon --test it landing_lint_split::
echo "s2039: ok"
