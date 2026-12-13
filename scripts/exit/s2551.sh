#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2551 exit test: a split check holds its node unit only while its node shards run, and
# unstarted GitHub shards come back to the node (#2596, decision 2326).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2551.md
# The node unit is back before the GitHub part returns; ungranted GitHub shards run on the node
# once each and their request is withdrawn; a shard GitHub has a runner for stays there; a full
# GitHub pool plans every shard for the node. Fakes driven by channels, no duration asserted.
cargo test -q -p mason-daemon --test it -- split_check_units:: split_hosts::
cargo test -q -p mason-daemon --lib -- node_split::
# A 4-way suite on a node with two job slots: all four shards run on the node and the check passes.
cargo test -q -p mason-daemon --test nodes -- a_sharded_suite_on_a_node_runs_every_shard_once
echo "OK s2551"
