# 4334: a session waiting on an unavailable account moves at once

Status: accepted. Replaces the default in 1722 ("`move_after` is off unless set") and, for an
unset `move_after`, the last paragraph of 2887.

Decision: when an account cannot take work and another can, the sessions waiting on it move
without being asked, in every routing mode, for the holds `limit`, `overage`, `credits`,
`budget`, `credentials`, `manual` and `outage`.

- With `[llm] move_after` unset they move at once, except when the known reset is under 5 minutes
  away (they stay) and on an outage (after 2 minutes, so a blip does not restart every session).
- A set `move_after` keeps its meaning (with 2727's 5 minutes for an unknown reset); a pause
  still moves a step with no live session at once (2379).
- They move in queue order, a move asked for counts as a session taken on the target, and no
  more move than the target has free.
- The automatic move keeps the project's pin, account and agent list and tier floor, and never
  goes to an account whose next session costs extra, whatever the spend policy.
- A session that holds a slot is left alone until its provider refuses it. A second develop
  attempt waits on its own account. Nothing moves back when the first account opens.
- A recovered session found alive at a held account counts as waiting and moves, also at a
  pause: its process is stopped and the step restarts with the handoff note.

Why: on 2026-12-28 four sessions waited 30 minutes for one account while another was open.

Cost: a move is a fresh session, so work the old session had only in its transcript is redone.
