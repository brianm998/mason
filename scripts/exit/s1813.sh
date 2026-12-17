#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1813 exit test: an exit-script change selects the scripts that read it (decision 1803).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --lib exitcov::
echo "OK s1813"
