# 3468: exit scripts that fail under coverage are confirmed before they count as red

Task 3745 (owner-approved set of 2026-12-22 on red full tests).

## Decision

- A failure under coverage is a suspicion (60 of 108 such scripts did not fail in the full test).
  One ordinary run at the tip decides it. All suspects go in one run, at debt priority.
- A confirmed red is a `base` ledger entry, so no task or batch is blamed for it. It records no
  error text, so it excuses the script by name: a script's whole output has no one message that a
  batch run could be compared with.
- One fix task per cause: scripts whose first failing line is the same once paths, numbers, hashes
  and timestamps are masked. The "first failing line" is the first line of the kept output tail
  holding a word such as `error`, `fail` or `panicked`, else the last line.
- **`known_red_max` leaves these entries out** (owner `mason:exitcov`). The ceiling stops landing
  when recent landings pile up reds. These are old failures becoming visible, each with a fix
  task, and dozens at once would freeze landing.
- A script that passed the confirmation is not run again until its text changes or the code it
  runs does. With a coverage entry for it the selection rules decide that. Without one, nothing
  says what it runs: it is run again when Rust code changed and the verdict is older than a map
  entry may get (`MAX_AGE_SECS`).

## Why not

- A new ledger `source`: every rule that excuses, lifts or re-runs a base red keys on `base`.
  The `owner` column marks the origin without a migration.
- Confirming inline in the coverage pass: it would hold the pass's runner lease and delay the
  next wave.
