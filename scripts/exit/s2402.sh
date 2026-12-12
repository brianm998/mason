#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2402 exit test: an empty bump tags the base (decision 2177).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2402.md
if grep -q 'already hold these values' crates/daemon/src/releases/githost.rs; then
  echo "FAIL s2402: the empty-bump error is still in githost.rs" >&2
  exit 1
fi
cargo test -q -p mason-daemon --test it -- files_already_at_the_values_bump_nothing_and_tag_the_base
cargo test -q -p mason-daemon --test it -- a_ready_build_bumps_pushes_and_leaves_a_draft_made_before_the_tag
echo "OK s2402"
