#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1343 exit test: triage answers questions first (decision 1333). Real daemons with the fake agent:
#  1. A question is answered by the fake triage session, applied like an owner's answer, recorded
#     and written down as triage's (not the owner's), and the task lands.
#  2. A skip_test question reaches the owner untouched: no session runs, the card stays open.
#  3. An answer that would carry out an excluded action, a session with no verdict, an escalation
#     and a project with the switch off all leave the question with the owner.
#  4. The guard's list, the config rules and the digest counts.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1343.md
test -f docs/decisions/1333-triage-answers-first.md
grep -q 'crates/daemon/src/triageguard.rs' crates/daemon/src/protect.rs
cargo build -q --workspace --bins
cargo test -q -p mason-daemon --test it triage::
cargo test -q -p mason-daemon --lib -- triageguard:: introspect::tests::
cargo test -q -p mason-adapter-api --lib -- triage
echo "OK s1343"
