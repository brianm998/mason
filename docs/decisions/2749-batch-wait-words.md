# 2749: batch waiting lines reuse the scheduler's explanation

Decision: put the broker's own explanation (prefixed with units wanted/free, or a node's held
count) into the existing waiting strings instead of adding structured protobuf fields. Why: the
text already carries holders, reservation and place in line; new fields would force regenerating
the Swift and Kotlin protocol code for a display-only change. Cost: clients get one string, not
fields. No change to granting, gates or trust files (reads `sched.rs` state only).
