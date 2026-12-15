# 2649: the daemon latency test asserts delivery, not wall-clock time

Decision: wall-clock asserts are removed from `protocol::a_state_change_reaches_a_local_client_within_250_ms`.

- Each demo step must deliver at least one view within the 5 s liveness bound; otherwise the test fails with the step index.
- Median and worst latency are printed only.
- The 250 ms target remains enforced by `scripts/exit/s11.sh` step 2a (median of N runs of `conformance latency`).
