#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1562 exit test: both run workflows upload hidden files (decision 1552).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1562.md
grep -n 'include-hidden-files: true' templates/github/mason-run.yml .github/workflows/mason-run.yml
cargo test -q -p mason-adapters an_upload_without_hidden_files_is_flagged
echo "OK s1562"
