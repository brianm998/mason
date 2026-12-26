#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 183 exit test: the batch union is verified locally before CI.
#  1. Two tasks, each green alone and red together on the batch suite: the first lands, the
#     second is sent back naming the first and does not land.
#  2. star's example landing config has a batch tier of the cheap static suites, and `mason doctor`
#     warns when a CI or PR mode has none.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo build -q --workspace --bins

run() {  # PACKAGE TEST-NAME [TEST-FILE]
  # CI runs `cargo test --workspace` first, which runs every one of these tests.
  [ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || return 0
  local args=(-p "$1")
  if [ -n "${3:-}" ]; then args+=(--test "$3"); fi
  # Read all of cargo's output first: piped into `grep -q`, cargo was killed writing the next
  # test binary's lines after the match, and pipefail made a passed test a failure (s4034).
  local out
  out=$(cargo test -q "${args[@]}" -- --exact "$2" 2>&1) && grep -q 'test result: ok. 1 passed' <<<"$out" \
    || { echo "FAILED: $2" >&2; tail -30 <<<"$out" >&2; exit 1; }
}
echo "== 1. a union-only red lands the first task and sends back the second"
run mason-daemon landing_modes::direct_ci_batch_red_only_on_the_union_lands_the_first_and_tells_the_second it
echo "== 2. star's batch tier and the doctor warning"
run mason-pipeline doctor::tests::star_example_has_a_cheap_batch_tier_the_impact_map_narrows
run mason-pipeline doctor::tests::doctor_warns_when_a_ci_or_pr_mode_has_no_batch_tier
echo "s183 OK"
