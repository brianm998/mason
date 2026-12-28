#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2053 exit test: provider_api.rs gates its Unix-only stand-in CLI and its tests.
# Six gates: the State import, the stand-in CLI and its wait helper, and three tests
# (one of them SR-16's owner test).
set -euo pipefail
cd "$(dirname "$0")/../.."

test "$(grep -c '^#\[cfg(unix)\]' crates/daemon/tests/it/provider_api.rs)" -eq 6
echo "OK s2053"
