#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s3128 exit test (#2941): the protected-change card shows the trust reviewer's verdict.
# A cargo test cannot grep the two clients or the feature table, so this script does all three:
# the daemon view test, the `review-objection` kind in both clients' sources, and the
# `[feature.trust-review-card]` table.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s3128.md
cargo test -q -p mason-daemon --test it -- trust_review_view
# The kind is the daemon's; each client draws the card from the review the approval carries and
# its tests name the kind.
grep -q 'review-objection' clients/swift/Tests/MonitorCoreTests/MonitorCoreTests.swift
grep -q 'review-objection' clients/compose/core/src/test/kotlin/mason/monitor/MonitorCoreTest.kt
grep -q 'review-objection' crates/daemon/src/views.rs
grep -q '^\[feature.trust-review-card\]' clients/features.toml
echo "OK s3128"
