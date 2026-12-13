# 2382: a batch is recorded finished after its verdicts

Status: accepted (touches protected landing.rs: owner approval needed).

Decision: `Runner::run` records the final phase with `finished_at` unset, delivers every
verdict, then sets `finished_at`. The takeover wait counts unfinished batches, so it now covers
the verdict window. Chosen over a `busy_projects` check in update.rs because the cause is the
ordering, and the busy check would leave `finished_at` lying to other readers.
Consequence: a batch shows its final phase while unfinished for the length of the verdict
delivery.
