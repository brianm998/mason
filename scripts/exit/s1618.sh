#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1618 exit test (decision 1608): the fake adapter asks a card whose recommended option has two
# steps on a registered node; the daemon shows them in the task view; a steps chat's agent calls
# revise_steps; the answer with steps_run resumes the agent with a note naming the revised version.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1618.md
echo "== 1. the card, the contract and the CLI"
cargo test -q -p mason-adapter-api --lib -- owner_steps unknown_host hosts_are_checked the_fallback_keeps_owner_steps
cargo test -q -p mason-pipeline --bin mason -- owner_steps_tests
echo "== 2. steps in the task view, revised in a chat, reported in the answer"
cargo test -q -p mason-daemon --test it -- owner_steps::
echo "OK s1618"
