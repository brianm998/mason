# 3692: a defect three tasks report is filed past the weekly cap, as proposed (#3852)

The weekly caps held most agent reports, and one defect reworded eleven times never reached the
owner.

- Held reports of a project are one item when their titles match (#1494) or they name the same file
  with lines at most 20 apart or the same function. A bare `lib.rs`, `mod.rs` or `main.rs` matches
  only itself.
- When three different tasks have reported an item it is filed once, as `proposed`, listing them.
  `max_open`, `per_week` and `max_steps` do not refuse it; the rollback cooldown does. Nothing runs
  until the owner approves. This loosens a limit, so the rule lives in `selfguard.rs`.
- The filed task counts in the week like any other. Later reports are refused as duplicates of it
  until it has been over for 7 days.
- If any reporter's work descends from outside text, the task has outside trust.

Trade-off: a wrong join can raise two different defects as one. The owner sees it before it runs.
