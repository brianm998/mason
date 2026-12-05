# 1660: Second-stage recovery

Status: proposed. Only the triage guard change is in code; the rest waits for the owner.

## Decision

1. Triage's Release topic judges the action, not the subject word. Real release, publish and
   credential actions are still refused. This changes a guard file, so it needs the owner's approval.
2. Proposed, not built: a second-stage session at the deep tier when recovery ends short, at most
   2 per task and 5 per day, once per failure signature, behind `[recovery] second_stage`
   (default off). Its wider powers (repair, file a task, wait and retry, a daemon-applied patch of
   exactly the approved diff) are a trust change and need approval before they take effect.
3. Proposed, not built: a red base applies `file_task` + `wait_for` by itself; `land_now` stays the owner's.

## Not verified

The Claude Code denial text, a live run, and the second-stage parts above.
