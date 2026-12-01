#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1466 exit test: causes of the red exit-script jobs on 1aef1abcd stay fixed. The Unix-only
# test is gated, the exit runner's time lines do not break s759, and every real script is on
# the checklist (s299). s07, s162 and s1144 start daemons or build, and are run as themselves.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -B2 'fn a_symlinked_directory_is_mapped_under_both_names' crates/daemon/src/xcodecache.rs |
  grep -qF '#[cfg(unix)]' || { echo "FAILED: the symlink test is not gated to Unix" >&2; exit 1; }
bash scripts/exit/s759.sh
MASON_SKIP_SWIFT=1 MASON_SKIP_COMPOSE=1 bash scripts/exit/s299.sh
echo "s1466 OK"
