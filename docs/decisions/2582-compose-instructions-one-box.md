# 2582: Compose Instructions dialog: one box, one Send

Decision: mirror the Swift change. The answer box text travels as the answer's context, and the
unticked steps are reported as `pending` (the daemon accepts it) instead of `skipped`. The draft is
part of `InstructionsState` so it survives Close like the ticks.
