#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2200 exit test: a task whose submission names a `follow_up` for a protected file files a
# proposed task linked to it when it lands, once; the unused-keys check holds (decision 1975).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2200.md
test -f docs/unused-keys.txt
cargo test -q -p mason-adapter-api a_follow_up_is_optional_and_needs_project_file_and_change
cargo test -q -p mason-daemon --test it follow_up_filing
cargo test -q -p mason-daemon --test it unused_keys
echo "OK s2200"
