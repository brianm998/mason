#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1334 exit test: a suite whose run goes remote carries its build in the same run.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q 'folded = Some(b.clone())' crates/daemon/src/jobs.rs
grep -q 's.build = folded.clone()' crates/daemon/src/jobs.rs
cargo test -p mason-daemon --test it suite_builds -- --quiet
echo "s1334 passed"
