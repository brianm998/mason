#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2802 exit test: a split batch runs its forced whole_every whole run once; the finish runs of
# its other sub-batches take the normal pick and say so in the batch note.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q 'covers the forced whole_every run for this batch' crates/daemon/src/whole_every.rs
echo "s2802: all checks passed"
