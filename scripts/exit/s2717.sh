#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2717 exit test: an owner-action task that waits on the owner is stuck / Needs you: the tile,
# header count, Home list, task graph and alert agree; paused or finished ones are not (decision 2492).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^# s2717' docs/stages/s2717.md
out=$(cargo test -p mason-daemon --test it owner_action_needs_you 2>&1) || { echo "$out"; exit 1; }
echo "$out"
for t in an_open_owner_action_task_is_stuck_counted_listed_and_alerted \
  a_ticked_task_leaves_the_pile_in_the_grace_and_a_paused_one_is_never_in_it \
  a_plain_queued_task_is_not_in_the_pile; do
  echo "$out" | grep -q "$t ... ok" || { echo "missing or red: $t"; exit 1; }
done
echo "OK s2717"
