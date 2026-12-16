# 2746: a base-confirmed red is recorded once

Status: accepted (owner asked 2026-12-16).

Context: a red develop showed up as reds in many landing batches. The freeze `raise_base` set had
the post-land source, which every green batch cleared, and no known-red entry or sighting was
recorded, so the next batch re-verified the same red.

Decision: record a confirmed named red as red on develop at once: one fix task by title, known-red
entries, a partial baseline, member sightings, and a freeze of source `base-red` that only the
red-develop watch lifts when the tests pass at a moved tip. `landing.rs` is protected; the change
there is one call in `raise_base`.

Consequences: later batches excuse the red and landing waits for the fix. Not done: narrower
admission (see s2994).
