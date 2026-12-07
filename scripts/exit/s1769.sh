#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1769 exit test: passes of the release-downloads poller over a fixture answer write the
# expected rows (first pass one per asset, an unchanged pass none, a changed count one), and a
# 304 writes nothing (decision 1759).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1769.md
cargo test -q -p mason-daemon --lib release_downloads::
cargo test -q -p mason-store --test releases download_snapshots
cargo test -q -p mason-store --test migration_lock
cargo test -q -p mason-adapters --test github releases_if
echo "OK s1769"
