# 4019: a queued `mason run` is the task's wait

- A task whose agent's `mason run` is queued, with none of its runs holding a slot, raises no
  `stuck:host` or `stuck:task`, and the restart guard refuses to restart it as waiting for
  capacity. `stuck:wait` judges how long it has waited, from when the run was asked.
- A run that holds its slot and is silent is judged as before, also when another one is queued.
- These waits are published apart from the step leases' waits: queue depth, ranking, limits and
  grants do not change.
