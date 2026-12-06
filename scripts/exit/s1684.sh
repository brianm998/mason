#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1684 exit test: the github-actions release provider replays recorded GitHub API fixtures
# (green, red before and after upload, a red best-effort store job, a reused tag, a cancelled
# run, visibility, delete_draft) and gets the outcome, warnings and visibility of each right.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1684.md
# The provider never publishes: no PATCH and no write of `draft: false`.
! grep -nE '"PATCH"|"draft": *false|\.method\("PATCH"\)' crates/adapters/src/github_release.rs
cargo test -q -p mason-adapters --test github_release
cargo test -q -p mason-daemon --lib config::tests::release
echo "OK s1684"
