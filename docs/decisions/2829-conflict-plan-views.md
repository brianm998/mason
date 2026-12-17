# 2829: One conflict graph feeds the progress messages, the views and the CLI

Status: accepted (#2826)

The owner sees why a task waits and how a batch was chosen from a single `conflict_view::Graph`, so the "waits:" message, the landing view and `mason landing [--conflicts]` cannot disagree.

- A batch's plan note is computed when the batch forms and kept in memory by its task set: afterwards the predictions about its members are dropped, so a live recompute would lose the pairs that held tasks out. After a restart the note is recomputed from the live queue.
- A pair is reported on its later task (queue order); a base conflict on its own task.
- A base conflict with a kept resolved-ahead merge is shown as kind `resolved`, with the commit.
