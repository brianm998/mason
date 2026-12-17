#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s3068 exit test (#2940): fix-forward repairs, conflict resolutions and the submit_change scan go
# through the trust reviewer. The trust_review_paths integration tests pass, and the fix-forward
# gate and the landing resolution check both call the reviewer.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -p mason-daemon --test it -- trust_review_paths
grep -q 'review(&found, &change, &head)' crates/daemon/src/fixagent.rs
grep -q 'crate::trustreview::judge' crates/daemon/src/landing.rs
grep -q 'crate::trustreview::judge' crates/daemon/src/jobs.rs
echo "s3068 OK"
