#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Two tasks whose union goes red. The fixture runs real landing with a scripted Claude CLI.
# mason: cargo-only
cargo test -q -p mason-daemon --test it -- landing_fix_rung::union_lands_with_one_fix_commit_and_no_split landing_fix_rung::weakening_the_test_in_a_red_union_is_refused_and_splits --exact
