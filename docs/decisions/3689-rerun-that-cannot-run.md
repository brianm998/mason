# 3689: two rounds with the same failing names stand for a rerun that cannot run

Task #3849. Changes verdict logic, so it needs the owner's approval.

## Rule

1. A rerun that cannot run is tried once more on the host of the first run, and only there.
2. If that fails too, the round has no result and is not charged. The note names the failing
   tests and the first run's log.
3. If the next judged round of the same task fails exactly the same names, and the rerun cannot
   run again, the failures are persistent: they are compared with the base and go to develop as
   after a rerun that ran.

## Trade-offs

- A test that is only flaky can be sent to develop if it fails in two rounds in a row and no
  rerun can run in either. Before, the step repeated without limit and told nobody what failed.
- "The same names" means the same set. A different set starts the count again.
- A rerun that does run in the second round decides, not the record.
- A green, or a later judged red, forgets the record, so only consecutive rounds count. Landing
  batches and debts have no task and keep no record.
