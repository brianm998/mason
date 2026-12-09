# 1968: Compose graph card progress comes from the sidebar's cells

Status: accepted (task 2148).

The Compose task graph card draws its progress bar from the `progress` cells of the task's sidebar row, which live `StepProgress` messages already update, using the same `CellFill` rule as the sidebar. No daemon change. A per-card `derivedStateOf` keyed by task id limits recomposition to the card whose cells changed. A task not in the sidebar's rows shows no bar rather than a guess.
