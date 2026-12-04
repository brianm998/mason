# 1620: a fresh holder grant makes a long wait a note, not a warning

Status: accepted (s1630). Amends 0605.

Context: `stuck:wait:1620` paged the owner for a task that had waited 453 min with the newest holder grant 0 min ago, position 1, longest run 0 min. The queue was moving, but the cumulative wait passed the bound max(`wait_m`, position x run) = 120 min.

Decision: with holders, `stuck:wait` fires only when the newest holder grant is at least `wait_m` old (a quiet queue). While grants are fresh, a long wait raises `stuck:aged-wait` (Note) once it passes `aged_wait_m`, with the whole-queue bound as evidence. The proposed exception (position 1 without a grant for longer than the bound) is dropped: the bound is at least `wait_m`, so the quiet rule already covers it, and the per-task grant time it needs is not in the facts.

Consequence: 0605's position x run bound no longer raises a warning; it stays as evidence only. The position 1 to 6 warns that 0605 accepted as a tradeoff go away.
