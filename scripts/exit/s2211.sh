#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2211 exit test: an owner's pick of "Waive: reason" on a weakening card asks for the waiver, and
# a waiver that cannot be recorded raises an alert.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
bash scripts/check-exit-guards.sh
grep -q '^Summary: ' docs/stages/s2211.md
cargo test -q -p mason-daemon --lib waive_labels
cargo test -q -p mason-daemon --test it -- weakening_answer
echo "s2211 OK"
