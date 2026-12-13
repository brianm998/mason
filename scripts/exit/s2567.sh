#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2567 exit test (#2610): a run the trigger adopted counts in the verdict although the floor,
# read before the push after a restart, is at its id; older runs on a reused ref stay out.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-adapters --test github -- \
  a_run_adopted_after_a_restart an_earlier_run_on_a_reused_ref a_cancelled_run_of_the_same_commit \
  runs_on_another_branch_or_below_the_floor a_debts_own_green_run trigger_adopts trigger_dispatches
