# 1741: the Compose chat keeps its logic in core, with an immutable composer

Decision: the Compose chat and Instructions dialog put every rule in `clients/compose/core` under the Swift MonitorCore names, and the app draws what core says. `ChatComposer` and `InstructionsState` are immutable data classes: a step returns the next value (and, for the composer, the text to send), where Swift mutates in place.

Why: Compose state is read from `mutableStateOf` values, which redraw when replaced, and the core tests then need no UI. The Swift tests carry over by changing `c.submit(working:)` into `c.submit(working).send` and `s.set(...)` into `s = s.set(...)`.

Per-step progress is `OwnerStepProgress`, since `mason.v1.StepProgress` already exists and the model imports the whole `mason.v1` package.
