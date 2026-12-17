#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1603 exit test (#1600): a submission that weakens a check is refused; an owner waiver for
# that exact diff hash accepts it with the findings in the note; one more commit is refused
# again; a non-owner cannot waive.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-daemon --lib an_owner_waiver_clears_the_refusal_for_that_diff_only -- --quiet
cargo test -p mason-daemon --test it only_the_owner_can_waive_a_weakening_finding -- --quiet
echo "s1603 passed"
