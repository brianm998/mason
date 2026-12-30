<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4390: how the Providers page says pacing and moved sessions (task 4594)

- Pacing is new fields beside `availability`, not a new word, so older clients still read it.
- A paced account takes the card level `waiting` (new work waits), not a new level word.
- Only an account that would otherwise accept is called paced; a hold, an outage or a full
  account says its own reason.
- Moves are counted per hold, in `meta`, so a restart keeps them and no migration is needed.
  A move off an account that is not held is not counted, nor are side sessions and queued tasks
  routed elsewhere, which had no session there to move.
- The owner's own pause reads "is paused", every other hold "is out". A reset more than a day
  away is named with its weekday.
