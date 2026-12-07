#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1723 exit test (decision 1713): an owner-action task is filed against a fake API that lists
# two of three names, the third is added, one re-check closes the task, and the runner's gate
# names the missing secret before and passes after. Only list endpoints are called, an agent
# never claims the task. Outcomes only, no timing assertions.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
for t in \
  two_of_three_names_leave_one_open_and_the_third_closes_the_task \
  only_list_endpoints_are_called_and_never_a_write_or_a_single_value \
  no_agent_claims_an_owner_action_task; do
  out=$(cargo test -q -p mason-daemon --test it -- "owner_actions::$t" 2>&1) || { echo "$out" >&2; echo "FAILED: $t" >&2; exit 1; }
  echo "$out" | grep -q '1 passed' || { echo "$out" >&2; echo "FAILED: $t did not run" >&2; exit 1; }
done
echo "s1723 OK"
