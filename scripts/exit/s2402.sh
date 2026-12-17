#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2402 exit test: an empty bump tags the base (decision 2177).
set -euo pipefail
cd "$(dirname "$0")/../.."

if grep -q 'already hold these values' crates/daemon/src/releases/githost.rs; then
  echo "FAIL s2402: the empty-bump error is still in githost.rs" >&2
  exit 1
fi
echo "OK s2402"
