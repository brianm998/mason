# 1895: owner waits expire to a safe default

Status: accepted, pending owner approval of the two trust/budget parts.

157 of 258 health sessions ended waiting 2 h for the owner, and unanswered questions took
in-flight slots.

Decision:

1. A task that needs attention takes no in-flight slot.
2. The clock may answer a card only when it is low-risk (key list plus the triage guard's topic
   screen; diagnosis cards by triage's action list). Everything else is reminded once and stays.
   The answer is marked as the clock's in `decisions.txt`, so the next agent knows the owner has
   not seen it. `review-cap` and multi-select cards are never answered by the clock.
3. A cause card's hold on automatic retries ends after a TTL.
4. A landing attempt no batch, queue or run holds is restarted into landing after a delay,
   by the same guarded restart every automated actor uses. A landing in a wait that guard would
   refuse is held, not tried. At most three accepted restarts a day; a refused try does not count,
   and its row is written once per task and reason a day (task 4305).
5. Health does not raise a finding about a task that has an open card.

Trust: `attention.rs` (a new actor that may answer) and the slot rule (a budget) need the owner's
approval.
