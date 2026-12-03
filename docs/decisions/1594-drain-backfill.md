# 1594: a drain for checks lets a batch start if it fits the checks' remaining time

**Context.** A takeover's drain held all landing for as long as the longest check ran (#1601).

**Decision.** A project with no running batch may start one while the drain waits when its typical batch length (high end of the middle half of landed batches, five or more) is at most the longest expected remaining time of the running checks (the same measure for their steps). Unknown means no. An admitted batch is no longer yielded for the drain; the takeover waits for it.

**Rejected.** Letting batches run past the check's end on a guess; admitting a second batch in a project that already has one.

**Not verified.** A real takeover. **Trust.** landing.rs and update.rs (protected); owner approval needed.
