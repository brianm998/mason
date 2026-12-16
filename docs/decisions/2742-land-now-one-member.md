# 2742: Land now on one member takes that member out of its batch

Land now on a task in a running batch of several used to stop the suites for every member, so
all of them landed unverified and owed debts. Other queues test a skip-the-line change rather
than everything around it.

Decision: a Land now mark on some, but not all, members of a batch of more than one makes the
batch stop at the next boundary and queue its tasks again (as a Force does). The marked task
keeps its mark and lands in a batch of its own, which runs the lint tier and the build floor and
owes its skipped suites as its own debts. The others form a smaller batch and verify as usual,
reusing the results still valid for it. A batch of one, or a batch in which every member is
marked, behaves as before. `POST /batches/{id}/land-now` (marks every member) and
`mason task land-now <id> --batch` keep the whole-batch behaviour. `land_now_check` is unchanged.

Under a freeze only the fix counts as marked.
