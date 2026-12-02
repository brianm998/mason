#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1525 exit test: a failed artifact download is tried again and bounded (#1541).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1525.md
cargo test -q -p mason-daemon a_503_on_the_artifact_download_is_tried_again_and_collected
cargo test -q -p mason-daemon a_download_that_keeps_failing_is_environmental_and_leaves_no_error_body
cargo test -q -p mason-daemon a_record_without_the_download_fields_still_loads
echo "OK s1525"
