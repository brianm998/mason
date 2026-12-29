# 4122: one incident per break of develop

Date: 2026-12-28. Status: accepted (owner's plan of 2026-12-27 to keep develop green). Task #4320.

## Decision

- A red joins an open incident when it shares a failing test or script name, or the same first
  error with paths and numbers removed, or when a failing exit script's failure lines name a test
  or script the incident holds. A diagnosis joins one whose names it mentions.
- A commit alone never joins. A line every red of a kind shows (`assertion failed`,
  `<suite> failed`, `could not compile`) is not an error that joins.
- One open incident holds one live fix task. A joining red adds its names and evidence to it; an
  urgent one raises it and marks its check. A ticket still proposed does not hold an urgent red.
- A red seen at a commit behind the tip is checked at the tip first (the tip's green verdict, or a
  run of the failing names). Only a proof drops it; anything that cannot be told is filed.
- A green verdict of the tip closes the incidents seen no later than it whose names are not in the
  known-red ledger, and records the commit. A close MASON proved for the fix task closes it too.
- A landed fix with a name still red is reopened (back to developing) instead of filing a second
  task.
- Incidents excuse nothing. The known-red ledger and its ceiling are unchanged.

## Why `meta` and not a table

A project has a handful of open incidents and 50 closed ones are kept. One value in `meta` needs
no migration.
