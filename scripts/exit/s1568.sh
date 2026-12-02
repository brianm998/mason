#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1568 exit test: a diagnosis row is written together with its card.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || exit 0
cargo test -q -p mason-store --test store a_diagnosis_added_with_its_card 2>&1 | tail -5 | grep -q 'test result: ok'
