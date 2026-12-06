#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1658 exit test: a fake-provider build runs to ready, is reported published, and the outcome
# and visibility recorded are checked (decision 1648).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1658.md
# The interface has no publish operation.
! grep -n 'fn publish' crates/adapter-api/src/release_provider.rs
cargo test -q -p mason-daemon --test it release_provider::ready_then_published
cargo test -q -p mason-adapter-api release_provider
echo "OK s1658"
