#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1513 exit test: one CI-watch ticket per cause. Three jobs of two workflows red on one compile
# error give one task naming all three, and a later pass with a fourth job adds no task.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it -- three_jobs_of_two_workflows_on_one_compile_error
cargo test -q -p mason-core --lib -- ci_watch::tests::one_swift_error ci_watch::tests::jobs_of_two_workflows ci_watch::tests::a_job_in_a_later_pass ci_watch::tests::a_gate_job_attaching
echo "s1513 passed"
