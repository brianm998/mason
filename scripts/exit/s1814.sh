#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1814 exit test: a compound of file_task and retry is decided as the retry (decision 1804).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --lib diagnose::
echo "OK s1814"
