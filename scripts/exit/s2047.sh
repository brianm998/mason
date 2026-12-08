#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2047 exit test (#1696): two older drafts and a newest one; publishing one is noticed, and
# cleanup lists exactly the superseded drafts. Nothing publishes.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2047.md
# No code path publishes: no `draft: false`, no PATCH of a release, no make_latest true.
if grep -rnE 'make_latest.*true|"draft": *false|"PATCH"|Method::PATCH' \
    crates/adapters/src/github_release.rs crates/daemon/src/releases/ >/dev/null; then
  echo "a release code path publishes" >&2
  exit 1
fi
cargo test -q -p mason-releases --lib -- assets:: visibility::
cargo test -q -p mason-daemon --test it release_draft:: -- --test-threads 1
echo "OK s2047"
