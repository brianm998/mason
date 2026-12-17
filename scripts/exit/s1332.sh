#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1332 exit test: review may run before test; a review red goes to develop without a test step.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-engine --test behaviour -- review_then_test test_then_review
cargo test -q -p mason-definition --test validate -- review_and_test next_between warns_only every_template
echo "s1332 passed"
