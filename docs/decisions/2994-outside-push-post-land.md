# 2994: a push to develop that landing did not make is tested at once

On 2026-12-17 hand merges turned about 36 daemon tests red and nothing noticed for hours: post-land runs cover only ranges landing pushed, and the red-develop watch needs the same test red in three tasks within six hours.

`outside_push` (a loop thread, `outside-push`, one pass a minute) fetches each project's base and compares its tip with the last one it judged. A new tip stands for two minutes (`GRACE_MS`) so a batch has recorded its head. The commits of `last..tip` (first-parent) that lie on no recorded batch's `base_tip..head` path are the outside push. For them `landing::run_outside_post_land` picks suites with `post_land_selection` (#3132), runs them at the tip as a post-land run does (landing rank, one rerun of a red), and:

- green: lifts known-red rows the run passed and asks the debt settle to pay the range's debts;
- red: puts each failing test in the known-red ledger (source `base`) and files one fix task per suite and error signature (`base_fix_once::file_or_join`, so a second sighting joins the open task), and raises the landing alert "<base> turned red at <sha> (outside push)", cleared when the ledger holds no red from that tip or a later outside run is green.

No admission hold is put on the project and no bisect or revert is tried: the commits are the owner's. A run that gives no result is tried again twice, then given up.

Trust: `crates/daemon/src/landing.rs` is protected; the owner approved filing on 2026-12-17.

Not verified: the pass has not run against the real remote; the per-test error is read from `---- test stdout ----` blocks in the run's notes and falls back to the run's first error; a watch started after a restart takes the tip it finds as its start, so a push made while the daemon was down is not tested; an early-landed sub-batch that records no `base_tip` could be taken for outside.
