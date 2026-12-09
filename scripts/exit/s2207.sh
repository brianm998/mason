#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2207 exit test: keep_on_skip is not a broadened skip, and an owner's "Waive" answer to a
# weakening card asks for the waiver.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
bash scripts/check-exit-guards.sh
grep -q '^Summary: ' docs/stages/s2207.md
cargo test -q -p mason-daemon --lib keep_on_skip_is_not_a_broadened_skip
cargo test -q -p mason-daemon --lib skip_true_after_a_space_or_colon_is_flagged
cargo test -q -p mason-daemon --test it -- weakening_answer
echo "s2207 OK"
