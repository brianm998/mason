# 2915: a debt is paid by a repay task

Summary: a payment is a task that travels the pipeline, so it ranks as task work and is never
yielded; green closes it with no change, red goes to develop.

The debts band ranks behind all task work and is stopped whenever a task waits, so payments
starved: 818 debts open, none tried since 2026-12-13. A task has a rank, a visible state,
criteria, and a develop step for a red result, so the payment becomes one. The `debt-pay` queue
stays for the debts a landing queues; only the owner's request (CLI, monitor) files a task.
One repay task is open per debt. Protected path: `crates/daemon/src/suites/**`.
