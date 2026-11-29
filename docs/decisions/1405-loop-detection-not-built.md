# 1405: no in-session loop detector

Decision: MASON adds no PostToolUse loop hook and no `loop` stop reason. The numbers are in docs/stages/s1415.md.

- Outside `run_check`, 0 of 1,637 sessions repeated a call 5+ times or a failing call 3+ times.
- `run_check` repeats are excluded from the comparison: the same input after a code change is a new check. Full runs that stay red on the same tests already raise the circling alert (decision 0504).
- The proposed rules would have hit those sessions. "Fifth identical call" matches 110 sessions. Adding the result to the identity still matches 10, all of them retrying while the daemon was unreachable, where ending the session would lose its work to an outage.
- Measure again if agents gain tools they can loop on, or a stored session shows a real loop. A detector should then leave `run_check` out, or reset on edits and ignore infrastructure errors.
