#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2230 exit test: a node that already has the commit is sent no (empty) bundle, and a node
# build to it starts its job instead of building here (decision 2005).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2230.md
# The skip is in send_snapshot_to, before any bundle is made.
grep -q 'send_base.is_none() && have.iter().any(|h| h == sha)' crates/daemon/src/node_exec.rs
out=$(cargo test -q -p mason-daemon --lib -- \
    node_exec::tests::a_node_that_has_the_snapshot_and_needs_no_base_is_sent_no_bundle \
    node_exec::tests::a_node_that_has_only_the_base_gets_a_bundle_that_excludes_it \
    node_exec::tests::a_node_that_has_the_snapshot_but_not_the_base_tip_gets_the_base \
    node_build::tests::a_node_that_already_has_the_commit_starts_the_build_with_no_bundle \
    node_build::tests::a_node_whose_mirror_lost_the_commit_gets_the_whole_history_once \
    --exact 2>&1) || { echo "$out"; exit 1; }
echo "$out" | tail -3
# All five ran: a renamed test must not pass by running nothing.
echo "$out" | grep -q 'test result: ok. 5 passed'
echo "OK s2230"
