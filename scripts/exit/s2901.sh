#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2901 exit test: a base red (and its freeze) is written only on a finished, red run of the
# failing suite on the base alone with the same failure; a green, unfinished or differently
# failing base alone leaves the red to the batch (batch #1601, 2026-12-15).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it -- --exact landing_base_red_verdict::a_member_red_with_the_base_alone_green_blames_the_member_and_freezes_nothing landing_base_red_verdict::a_true_base_red_still_freezes_with_the_run_and_the_error_in_the_reason landing_base_red_verdict::the_base_red_another_way_than_the_batch_is_not_frozen_and_the_batchs_red_goes_back landing_base_red_verdict::a_base_alone_run_that_did_not_finish_is_no_base_red
