# 2516: rewrite a stale wait_for on a diagnosis card

A `wait_for` is checked against its target's state whenever a card is built, answered, applied, or its target changes state. Landed: retry instead. Proposed: the owner's answer queues it first. Canceled, failed or deferred: the wait or the option is dropped. Rejected: refusing only at click time, which leaves the monitor showing options that cannot work.
