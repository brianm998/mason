# 1744: owner notes extend the existing store

Decision: `mason task note` appends to the per-task `owner-notes` file (task 988) with `kind` and `by`, instead of a `notes` field folded from a new event.

Why: the file already reaches agent prompts, the reviewer, `task show` and the monitors, and a tracker sync cannot overwrite it. No protected file (`task.rs`, `prompts.rs`) needs to change.

Consequence: no event, so a monitor sees a new note at its next task fetch. Reporter notes (R5) are stored with kind `reporter` and are never rendered in the owner section.
