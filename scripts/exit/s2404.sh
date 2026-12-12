#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2404 exit test: landing promotes the verified commit from a clean worktree, and pull requests
# merge by SHA (decision 2179). The daemon integration tests are the three cases of the task.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2404.md
cargo test -q -p mason-daemon --test it promote_verified
cargo test -q -p mason-landing --test batch during_reverify
echo "OK s2404"
