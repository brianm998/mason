#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2263 exit test (task 2242): the triage switch-off test is deterministic.
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2263.md
cargo test -q -p mason-daemon --test it triage::
cargo fmt --all -- --check
