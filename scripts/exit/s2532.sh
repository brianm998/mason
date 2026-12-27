#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2532 exit test: CI starts masond --demo on Windows, no code reads /dev/urandom, and startup
# I/O errors name a path. A static check; the Windows job itself runs on GitHub.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(dirname "$0")/../.."
grep -q 'masond --demo smoke' .github/workflows/ci.yml
grep -q "'--demo','--data-dir'" .github/workflows/ci.yml
! grep -rn '/dev/urandom' crates/daemon/src --include=*.rs | grep -v '^\S*:[0-9]*:\s*//' | grep -q 'File::open'
grep -q 'cannot take the single-instance lock in' crates/daemon/src/main.rs
grep -q 'serving failed (data dir' crates/daemon/src/main.rs
grep -q 'cannot create the owner secret file' crates/daemon/src/loopback.rs || grep -q 'create the owner secret file' crates/daemon/src/loopback.rs
echo "OK s2532"
