#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1431 exit test: s22's section 3 reads the review's refusals only after the review completed.
# The daemon files the first proposal inside its loop over the findings, writes
# analyst-refused.txt after the loop, and marks the review completed after that, so a wait for
# the proposal alone races the file. Pass another copy of s22.sh as $1 to check that copy.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
s22=${1:-scripts/exit/s22.sh}
fail() { echo "FAILED: s1431: $1" >&2; exit 1; }
section=$(sed -n '/^echo "== 3\./,/^echo "== 4\./p' "$s22")
[ -n "$section" ] || fail "$s22 has no section 3"
line_of() { grep -nF -- "$1" <<<"$section" | head -1 | cut -d: -f1 || true; }  # empty when absent

done_at=$(line_of 'wait_for 60 "the review to complete" review_done')
[ -n "$done_at" ] || fail "section 3 does not wait 60 s for the review to complete"
for read in 'refused=$(find' 'analyst-refused.txt' 'm health'; do
  at=$(line_of "$read")
  [ -n "$at" ] || fail "section 3 no longer has: $read"
  [ "$done_at" -lt "$at" ] || fail "section 3 has '$read' before the review completed"
done
for kept in "chk=\$(m proposals); grep -q 'Review steps queue behind develop' <<<\"\$chk\"" '[ -n "$refused" ]' \
  'grep -q "Something feels slow" "$refused"' 'grep -q "unknown metric" "$refused"' \
  "grep -c 'Something feels slow\\|Morale is low')\" = 0 ]" "grep -q '\"rule\": \"review\"'"; do
  [ -n "$(line_of "$kept")" ] || fail "section 3 lost the check: $kept"
done
[ "$(grep -c 'wait_for ' <<<"$section")" = 1 ] || fail "section 3 should have exactly one wait"
! grep -qE '\|\| true|(^|[;&| ])sleep ' <<<"$section" || fail "section 3 has a sleep or '|| true'"

# The wait's condition, run against a stand-in for `mason review --json`.
eval "$(grep -E '^review_done\(\)' <<<"$section")"
m() { printf '%s\n' "$reply"; }
for reply in '{}' '{"last": null}' '{"last": {"task": 1}}' 'not json'; do
  ! review_done 2>/dev/null || fail "review_done holds for: $reply"
done
reply='{"last": {"task": 1, "completed": 1700000000000}}'
review_done || fail "review_done does not hold for a completed review"
echo "s1431 OK"
