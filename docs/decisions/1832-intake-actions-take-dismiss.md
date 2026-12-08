# 1832: Intake actions are the owner's, recorded in the store and the log

Status: accepted (task #1748).

**Decision.** `take` labels the issue (so the tracker agrees) and records the decision in
`intake_decisions` either way; the poll treats a taken issue as admitted. `dismiss` hides a
candidate until the tracker shows an edit newer than the dismissal. All three are owner only,
logged as `IntakeDecided`, and followed at once by one full look at the tracker.

**Why the store row even when labelling works.** The per-issue `--as` has to outlive a restart
between the take and the import, and a label removed later must not un-take an issue that is waiting
on a blocker. The row only matters for issues not yet imported.

**Why one event kind.** The decision changes nothing in the world, so a single `IntakeDecided` with
a `decision` word keeps the codec, reducer and monitors to one addition.

**Not decided here.** `--refine` (R4), the monitors' pages (R6, R7).
