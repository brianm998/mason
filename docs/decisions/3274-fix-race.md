<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 3274: the fix rung races the split search

Status: accepted (task 3465).

## Decision

`[on_red] fix_race = true` (default off) runs the fix rung beside the search for the culprit
instead of before it. The ladder starts the repair on its own thread, in `<int_wt>-fix` on
`<int_branch>-fix`, and goes straight on to blame and bisect. `fix_race_slot_wait` (default
`2m`, `0s` allowed) is how long the leg waits for an LLM slot. The parser needs `rerun-failed`
before `fix` and `bisect` after it when `fix_race` is on.

A verdict cell (`Open`, `FixWon(head)`, `SearchCommitted`) settles it: the first side to leave
`Open` wins.

- The leg's verified win moves the batch branch to the fix head and every member lands with
  the fix commit on top of the batch merge (`Verdict::FixedForward`). The search stops at its
  next probe boundary.
- A search answer that names someone, a base red it can prove, or a half landing early closes
  the cell for the search: the leg is told to stop (not counted, not remembered), and a commit
  it made is saved as `fix-race-<n>.patch` in the batch's log directory, named as unverified in
  the parked tasks' feedback.
- A search that settles on nobody waits for a live leg for the rest of its `fix_timeout` before
  the blame judge and before every task goes back.

## Race-only gate rules

1. Every repair goes to the trust reviewer, flagged or not, also in a project with no `[self]`
   (the default review model). Refused or unavailable is a refusal.
2. A weakening finding is judged by the reviewer; an objection refuses the repair. Nobody is
   asked mid-race.
3. A path in `PROTECTED` or the project's `protect` globs is refused, even one a member added
   and even with the reviewer's approval: it needs the owner. The patch is saved. The serial
   rung keeps #2940 as it was.

The daemon amends `Landing-Batch`, `Landing-Members` and `Landing-Red` trailers into the repair
commit before the gate. `landing-fix-runs.jsonl` records `mode`, `won`, `search_ms`, `probes`.

## Evidence

A verification writes the red evidence of its Runner (`Evidence`: CI jobs and pages, infra, lint
files/places/text, floor and real-CI flags, service error, probe runs). The leg has a Runner of
its own, so its verifications and its service errors cannot touch the search's evidence. Its
reds are logged as `b<id>-r<round>-race<n>` and are never written to `red_tests`, the known-red
ledger, flaky stats or freezes, and never call `raise_base`.

## Why protected changes in landing.rs / crates/landing

The ladder, the verdict and the config parser are the guards; the race adds a rule to the gate
(every race repair reviewed, protected paths refused) and loosens none.

## Turning it on

Add `"fix"` after `"rerun-failed"` in the project's `[on_red] ladder` and set `fix_race = true`
in its `landing.toml`. star tries it first; the owner makes that edit (protected in star).
