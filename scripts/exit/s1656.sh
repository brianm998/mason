#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1656 exit test: the release.toml parser accepts the valid fixtures, refuses the
# malformed ones naming line and field, and the crate stays free of I/O (decision 1646).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1656.md
bash scripts/check-pure.sh crates/releases/src
cargo test -q -p mason-releases --test fixtures
# Every fixture file is used by the test.
for f in crates/releases/tests/fixtures/*.toml; do
  grep -q "fixtures/$(basename "$f")" crates/releases/tests/fixtures.rs || {
    echo "fixture $f is not used by tests/fixtures.rs" >&2
    exit 1
  }
done
echo "OK s1656"
