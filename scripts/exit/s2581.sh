#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2581 exit test (decision 2356): a real daemon with the scripted agent asks a card whose option
# has two owner steps; the answer's steps_run holds one `done` and one `pending` step, and the
# agent's note names the second as not ticked.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2581.md
cargo test -q -p mason-daemon --test it -- owner_steps_pending::
echo "OK s2581"
