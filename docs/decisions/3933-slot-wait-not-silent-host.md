# 3933: a slot wait is not silence

- A step's open wait for rationed capacity (`is_capacity_wait`) counts as waiting for health even
  when the broker's snapshot lacks it (a wait beside the step's lease, such as a base check's).
  Such a task raises no `stuck:host`; `stuck:wait` judges the wait.
- `stuck:task` subtracts past capacity waits from the time in state, as `stuck:long` does, and is
  not raised while a capacity wait is open.
- `wait_class` reads a `base check: ` wait by the text after that prefix.
