#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2053 exit test: provider_api.rs gates its Unix-only stand-in CLI and its tests.
set -euo pipefail
cd "$(dirname "$0")/../.."

test "$(grep -c '^#\[cfg(unix)\]' crates/daemon/tests/it/provider_api.rs)" -eq 5
echo "OK s2053"
