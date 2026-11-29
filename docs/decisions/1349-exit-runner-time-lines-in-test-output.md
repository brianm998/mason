# 1349: exit-runner time lines in test output

Decision: the exit_runner_budget test compares verdict lines only. The runner keeps printing `MASON-EXIT-TIME` for the weights file; no timing value is asserted.
