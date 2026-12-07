#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1688 exit test: a start through a loader that predates the bundle runs the bundle's masond,
# and `codesign --verify --strict` passes on it (macOS only; the tests are empty elsewhere).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1688.md
cargo test -q -p mason-daemon --test bundle_relaunch
cargo test -q -p mason-core --lib running_outside_the_bundle
echo "OK s1688"
