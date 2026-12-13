#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2414: the weakening scan knows tokio tests, exit scripts and the advisory label.
set -e
cd "$(dirname "$0")/../.."
grep -q '#\[tokio::test' crates/daemon/src/protect.rs
grep -q 'removed-exit-check' crates/daemon/src/protect.rs
grep -q -- '--no-renames' crates/daemon/src/selfguard.rs
grep -q 'weakening scan (advisory)' docs/self-hosting.md
