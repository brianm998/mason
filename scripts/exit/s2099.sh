#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2099 exit test: a diagnosis is shown the open tasks that may cover its failure, an agent's
# filing is compared with every live task, and a duplicate file_task waits instead.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'related: &\[(u64, String)\]' crates/daemon/src/diagnose.rs
cargo test -q -p mason-daemon --lib -- diagnose::tests::the_prompt_lists_related diagnose::tests::needles_are diagnose::tests::a_duplicate_refusal
cargo test -q -p mason-daemon --test it diagnose_dupes
echo "s2099 passed"
