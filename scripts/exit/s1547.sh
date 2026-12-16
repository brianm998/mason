#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1547 exit test: an unapproved extension makes the task wait, and a card cannot claim the approval.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon approval_wait_tests
cargo test -q -p mason-adapter-api an_extension_approval_cannot_be_claimed_in_an_answer
echo "OK s1547"
