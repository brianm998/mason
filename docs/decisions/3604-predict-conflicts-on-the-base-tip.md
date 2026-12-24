# 3604: a conflict between two waiting tasks is predicted on the base tip

Task 3888. A predicted pair keeps two tasks out of one batch, so it must mean the two conflict with
each other, not that one of them conflicts with the base.

- Two heads clean against the tip are compared as their merges with the tip.
- If either conflicts with the base, only a conflicting file that both tasks' own changes (from their
  merge base) touch counts.
- The base's conflict is reported against the base, and it does not count towards "conflicts with N
  waiting tasks" for a task that is clean against the base.
- The stored prediction key carries a version (`2:<tip>`). Bump it when the meaning of a stored
  answer changes.

Trade-off: a pair with a stale head can miss a conflict in a file only one of the two changes (a
rename, say). The batch assembly still finds it.
