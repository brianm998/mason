# 2758: owner debt requests go on the debt-pay queue

Status: accepted (s3006)

A request to pay a debt holds a request-pool worker for the whole payment, minutes to hours, and
a request waiting for the one-payment-at-a-time lock holds its worker too. Four clicks stopped
the API. The route now queues the debt on `debt_pay_queue` and answers at once; the `debt-pay`
thread pays it. Owner requests are paid before landing debts, in the order made; a landing debt
already queued moves up; no debt is queued twice.

The queue is in memory, like the landing queue. A restart drops it: the debt stays open and the
idle pass or another request pays it. `pay_with` and its wait loop are left as they are; only
the `debt-pay` thread and the idle pass wait on it now. The change to the protected
`suites/evidence.rs` only adds queue order and a lookup, no gate or verdict logic.
