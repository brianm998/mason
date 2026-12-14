#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2718 exit test: a leaked world slot is named in the log (holder in the timeout line, a
# `mason-world-leak` line), the parser turns it into a failed `world_slot_leak::<test>`, and the
# rule checker blocks `std::mem::forget(scratch)` and warns on signals to listed pids.
set -euo pipefail
cd "$(dirname "$0")/../.."
out=$(MASON_TEST_WORLDS=1 cargo test -q -p mason-daemon --test world_slots -- finished_holders_are_named_as_leaks a_timeout_names_the_tests 2>&1) || { echo "$out"; exit 1; }
echo "$out" | grep -q "2 passed" || { echo "$out"; echo "s2718: world_slots tests did not run"; exit 1; }
cargo test -q -p mason-testing --lib -- a_world_leak_line
cargo test -q -p mason-daemon --lib -- rules::tests::forgetting_a_scratch rules::tests::signals_to_pids
echo "s2718 passed"
