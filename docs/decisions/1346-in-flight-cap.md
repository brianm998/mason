# 1346: a per-project cap on tasks in flight

Decision: `max_in_flight` in a project's registration holds admission while the project has that many tasks admitted and not landed, failed or canceled. Urgent tasks are held too. Unset or 0 means no cap.

- Admission counted free LLM sessions only; agents parked on checks hold none, so new tasks kept starting while the runners were full.
- The cap is live (read from the registration at each admission), settable from the Project page and `mason project set`.
- `stuck_after_h` (default 6) alerts when the oldest in-flight task of a priority has not changed state in that time while a younger one of its priority did.
- Owner approved on 2026-11-27 (pipeline-health review). The default of 10 for mason is set in its registration, not in code.
