#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1770 exit test: a needs_owner session that timed out (needs_owner_ttl_m = 0) does not
# open another session for the same unchanged finding on the next ticks.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it -- \
  a_timed_out_question_is_not_asked_again_and_the_prompt_names_it \
  a_needs_owner_session_does_not_block_a_new_finding_and_times_out
