# 4762: A cause card's actions name their tasks, and a duplicate filing waits

A cause card (s1176) speaks for several tasks.

- An action may carry `tasks`, a list of the card's task numbers, and applies only to them. Left
  out, it applies to every task on the card. A number that is not on the card is refused at
  `submit_diagnosis`.
- A recommended option that leaves a task of the card out is never applied by itself, and the
  card goes on holding that task's automatic retry.
- A `file_task` that duplicates an open ticket files nothing. Its tasks wait for that ticket, and
  a later `retry` or `explore` of theirs is stored with the wait and runs when the ticket lands.
  A retry at once would end the wait it had just recorded.
- A task that a later `land_now` of the option lands does not wait. `land_now` stays the owner's:
  nothing lands and no debt is recorded until the option is picked.
- A duplicate of a proposed or deferred ticket is still refused, as on a card for one task:
  nothing moves such a ticket by itself, so the wait would never end.
