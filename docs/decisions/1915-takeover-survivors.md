# 1915: a takeover waits only for what a restart loses

A drain waited up to `takeover_wait_s` for every running check and suite, and held new ones at
their door, though most are found again after the restart (remote.rs reconcile, #1244, #1253,
#1957) or sit in a step host that keeps running across the `exec`.

- `update::run_survives` is true for a run with a place: `GitHub`, `remote`, a node's resource,
  or `here` (a step host). `blocking_check_lines` lists only runs that do not survive, so the
  waiting and "which abandons" lines name only those and batches.
- `Landing::set_work_survives` (set by `drain_within`, cleared by `set_draining`) makes
  `holds_work` false: new checks and suites start at once.
- Still waited for: a promoting or non-reopenable batch (`takeover_waits_for`), and any run
  with no place (no known adoption path). `takeover_wait_s` still caps that wait.
- Not verified: that a local `here` check survives in every case, or the agent-socket sibling
  task's effect (an agent waiting on a check may still lose its call); no run against a real
  takeover. The exit script covers the predicate and the door only, not a fake GitHub run.
- Trust: update.rs is in `PROTECTED`; the change needs the owner's approval.
