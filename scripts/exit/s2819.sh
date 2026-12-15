#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2819 exit test: two waiting tasks that conflict and one that does not; the trial merge predicts
# the conflict before any batch forms, and the first batch holds only tasks that do not conflict.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2819.md
cargo test -q -p mason-landing --test predict
cargo test -q -p mason-daemon --test it conflict_prediction
echo "OK s2819"
