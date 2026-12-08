#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2083 exit test: the DOWNLOADS view and the download fields of the Releases and Release views
# are built from seeded snapshots and compared with schemas/golden/downloads (decision 1858).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2083.md
for g in no-repo tracked-hidden-other one-day build-assets; do
    test -s "schemas/golden/downloads/$g.json"
done
cargo test -q -p mason-daemon --test it downloads_view::
cargo test -q -p mason-releases --lib downloads::
cargo run -q -p mason-conformance -- features clients/features.toml
echo "OK s2083"
