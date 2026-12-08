# 1892: reopen a red batch in its later round

Status: accepted (task #2089; touches protected `landing.rs`, owner approval needed).

Decision: keep the resume record at every round and reopen a verifying batch in the round it
was in. The split's verdicts need no new table: `batch_runs` already keeps every verdict, keyed
by base tip, task heads and filter, and `batch_splits` keeps the record for the page. The replay
reads them. Promoting batches stay out of scope (the drain waits for them).

Rejected: a new table of split state (it would duplicate `batch_runs`); a migration.
Risk: a crash between a round's start and its resume record leaves the previous round's
record; the tree check then fails or the same tree is reused, both correct.
