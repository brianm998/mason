# 2332: pending commands keyed by named targets

Task #2580. Decision: record the pending command in `MonitorModel.send` (the one path every command
takes) instead of in each caller, keyed `kind:name` derived from the command (raw path or body).
Why: 32+ call sites; a new command cannot skip it, and a source-scan test (`PendingControlsTests`)
fails when a raw write path maps to no target. Provider pause/resume end when the view shows the
change; others end on the answer. Alternative rejected: per-method bookkeeping (easy to forget).
Trust: `clients/features.toml` gains `[feature.control-pending]` (protected; owner approval needed).
