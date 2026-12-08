#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1801 exit test (#1695): the release runner against a scratch repository, with an origin, a
# real event store and the fake provider. Each failure point is injected and the outcome, the
# tags, the drafts and the base branch are compared with the table in docs/releases.md:
#   a gate refuses            -> failed-before-upload, no tag, no draft, base untouched
#   a bump races a landing    -> failed-before-upload, the landing's commit stays, no tag
#   a build red before upload -> failed-before-upload, tag and draft deleted, bump reverted
#   a build red after upload  -> failed-after-upload, tag and draft kept, bump kept
#   kill -9 mid-build         -> the build resumes from the replayed log, one build only
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s1801.md
grep -q 'MASON creates it; workflows only upload' docs/releases.md
cargo test -q -p mason-daemon --test it release_runner::exit_ -- --test-threads 1
echo "OK s1801"
