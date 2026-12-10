# 2054: a flaky-test fix leaves its quarantine on probation

Status: accepted

A fix task that lands is not proof the flake stopped. The automatic quarantine now stays on probation after landing and is lifted only after 20 later green runs (`PROBATION_PASSES`). Flakes before the last landed fix are not counted toward a new quarantine. A flake during probation keeps the quarantine and files a task that names the earlier fix tasks. The state is encoded in the quarantine reason (`[probation n/20]`) to avoid a store migration. A quarantined test still runs and is reported.
