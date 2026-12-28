# 3594: a red batch's cause hunt has a time

Decision: `on_red.cause_cap` (default 30 min) bounds a batch's search for the cause of a red,
counted from its first red, fix rounds included. At the cap the runs stop, the suspects go back to
develop with the evidence, the batch ends, and its other members land in the next batch. A
fix-forward a gate refuses ends the hunt the same way, at once.

- Suspects: the members the ladder's blame has narrowed the red to (blame by impact), else every
  member still in the batch.
- After a refused repair the blame that runs nothing (the lint red's files and compile errors) is
  still tried first; no split, rerun or further round of search follows.
- The cap stops only the hunt. A round verifying what is left after a blame is not cut; if it
  goes red past the cap, it ends at once.

Why: on 2026-12-21 batch #2087 spent 192 min in "finding the cause" after a refused fix-forward.
The cost: a refused repair now sends back tasks a bisection might have cleared.

A red batch already left the line (decision 2740); the queued tasks' wait text and views now say
so too.

Superseded in part by decision 4052 (#4325): the suspects are no longer sent back; they are divided
into halves. The cap itself stands.
