# 1660: Second-stage recovery

Status: built behind `[recovery] second_stage` in `daemon.toml` (default off). The owner approves
the powers and budgets below before the switch is turned on.

## Decision

1. Triage's Release topic judges the action, not the subject word. Real release, publish and
   credential actions are still refused. This changes a guard file (`triageguard.rs`), so it needs
   the owner's approval.
2. When recovery ends short (a hand-off, a repair that made no commit or could not start) one
   more session runs at the deep tier in the task's worktree: `crates/daemon/src/second_stage.rs`.
   Bounds, read from the `recoveries` table (no migration): once per failure signature, 2 per
   task ever, 5 per day across projects. Over a bound, the hand-off names the bound. The session
   is a repair-kind session: it commits a change (tested by `run_check`, guards unchanged) and
   the task is retried from the step after develop. It may fix the task's own not-yet-landed
   exit test. It may not touch protected paths, weaken or delete a test or gate, touch
   credentials or releases, push or land. The constants are proposals for approval.
3. A red-base cause diagnosis whose recommended option is only `file_task` and `wait_for`
   applies by itself: the fix is filed (or the filing dedupes onto an open one), the failed task
   waits for it, and the existing wait retries it when it lands. A recommended option that also
   holds `land_now` is split: the safe actions apply and a pending card offers `land_now` alone.
   `land_now` is never applied by itself. This changes `decide` in `diagnose.rs` (verdict logic).
4. A repair or second-stage session that calls `ask` leaves a pending card (each option retries
   with the owner's words), not a silent hand-off.
5. A write the harness refuses (an `Edit` or `Write` tool result that says permission denied) is
   detected from the stream (`AgentEvent::Denied`, `StepReport::denied`) and becomes a card with
   an `apply_patch` option when the daemon can carry it out. The option carries the path, the old
   and new text and a hash of the three; applying refuses on a hash mismatch, a path outside the
   worktree or in `.git`, or an old text that is not there exactly once, then writes, commits
   (`-s`) and retries from the step after develop. This is a daemon-applied edit of exactly the
   approved change, including a path that the harness protects: a trust change. A refusal that
   cannot be carried out is never offered.
6. The recovery view (`recovery::view`) lists every decision for the current failure in order
   (`ran`) and `owner_decision`, the one thing the owner must decide while a card or hand-off waits.

## Not built

A second-stage verb to file a task or wait from inside the session: the red-base apply covers
filing a fix and waiting, and the session itself ends with a commit.

## Not verified

The exact Claude Code denial wording (the matcher is `is_permission_denial` in `claude.rs`; it
accepts "permission" with "denied", "not allowed", "requires approval" and similar, and is tested
on a recorded-by-hand fixture, not a live stream). A live run with a real agent. That a task
filed by the red-base path lands by itself: the wait's retry on land is the existing
`diagcause::pass_waits`, not retested here. Why exit-scripts ran out of time on earlier rounds is
filed as mason #1962.
