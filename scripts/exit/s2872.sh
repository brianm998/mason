#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# A red batch is confirmed by a rerun of the failing test binaries (landing_rerun_binaries), and a
# test one member added sends that member back with no split (landing_blame_author).
# mason: cargo-only
cargo test -q -p mason-daemon --test it -- --exact landing_rerun_binaries::a_flaky_binary_is_confirmed_by_its_own_rerun_and_the_batch_lands
cargo test -q -p mason-daemon --test it -- --exact landing_blame_author::the_member_that_added_the_failing_test_goes_back_with_no_split landing_blame_author::a_failing_test_the_base_has_goes_to_the_next_rung landing_blame_author::two_members_touching_the_file_go_to_the_next_rung
