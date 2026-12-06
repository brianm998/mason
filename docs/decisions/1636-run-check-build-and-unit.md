# 1636: `run_check` gets `build` and `unit`

Status: accepted (task 1669).

Decision: the project definition names the light checks per suite with `check = "build" | "unit"`; `run_check` with that name runs only those suites, narrowed to the change, on the `test-small` lane. `tests` stays the full check.

Why: develop is the largest share of task time and most checks only need compile status and the unit tests beside the change. A per-suite key lets star and other projects map their own suites; a project with none keeps the old behaviour.

Alternatives: `[binding.build]` levels would have reused the binding grid but made the check name part of the monitor's grid; a suite key is simpler and keeps `tests` untouched.

Consequence: a red `build` or `unit` does not change what the next `tests` re-runs; they record no greens. The submit gate and check placement tickets build on these names.
