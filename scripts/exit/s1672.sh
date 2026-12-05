#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1672 exit test: under `verify = "after"` two tasks land one at a time; a planted red in the
# second makes the post-land run red, holds admissions and files one fix/revert task (decision 1662).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1672.md
cargo test -q -p mason-landing verify_reads_before_or_after
cargo test -q -p mason-daemon --test it landing_verify_after
echo "OK s1672"
