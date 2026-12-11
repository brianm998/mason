#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2331 exit test (#2295): a GitHub Actions dry run dispatches on the base branch, not a sha.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2331.md
test -f docs/decisions/2106-dry-run-base-branch.md
! grep -q 'dispatch_workflow(&w.file, &r.sha' crates/adapters/src/github_release.rs
cargo test -q -p mason-adapters --test github_release
echo "OK s2331"
