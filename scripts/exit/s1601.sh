#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1601 (#1598): health and triage sessions get the state tools, so task_state answers.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q 'read_only_contract(StepKind::Health' crates/daemon/src/health.rs
grep -q 'read_only_contract(StepKind::Triage' crates/daemon/src/triage.rs
cargo test -p mason-daemon --test it read_only_session_contracts_answer_state_calls
echo "RESULT s1601: health and triage contracts carry the state hook $(date +%F)"
