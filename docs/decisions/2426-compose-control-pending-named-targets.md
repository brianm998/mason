# 2426: Compose pending commands keyed by named targets

Task #2581. Decision: as in the Swift monitor (2332), record the pending command in the one path
every command takes (`MonitorModel.send` -> `beginPending`), keyed `kind:name` from the command, not
in each of the 39 `raw` call sites. A source-scan test (`PendingNamedTest`) fails when a raw write
maps to no target. Why: a new command cannot skip it. Rejected: per-method bookkeeping.
Trust: `clients/features.toml` `control-pending` compose = "done" (protected; owner approval needed).
