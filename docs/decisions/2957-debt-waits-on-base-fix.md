# 2957: a repay task waits for the base-fix task of its red

A red repay run excused only by ledger entries with an open fix task reuses the diagnosis-wait
edge (#2744, #3059) rather than a new mechanism: the task fails with the reason and waits;
landing of the fix retries it from the test step. Chosen over going to develop because an agent
cannot fix a red that is already owned by another task. Touches crates/daemon/src (repay.rs).
