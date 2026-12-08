#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1601 (#1598): health and triage sessions get the state tools, so task_state answers.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
# Health's call became `read_only_contract_with(` (task 1985), with the kind on the next line.
python3 -I -c 'import re,sys; sys.exit(0 if re.search(r"read_only_contract(_with)?\(\s*StepKind::Health", open(sys.argv[1]).read()) else 1)' crates/daemon/src/health.rs
grep -q 'read_only_contract(StepKind::Triage' crates/daemon/src/triage.rs
cargo test -p mason-daemon --test it read_only_session_contracts_answer_state_calls
echo "RESULT s1601: health and triage contracts carry the state hook $(date +%F)"
