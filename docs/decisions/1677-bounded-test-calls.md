# 1677: bound each CLI call and the whole admit test

The bound sits on each call (120 s, killed with SIGKILL) and on the whole test (1200 s), because
a stuck call cannot see a deadline checked between polls. The 900-s floor of `wait_task` is not
applied: two such waits would use half the batch kill. The deadline guards; it is not asserted
as a pass condition.
