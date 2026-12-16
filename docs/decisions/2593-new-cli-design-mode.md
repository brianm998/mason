# 2593: `mason new` design mode in the CLI

Decision: the CLI is a thin client of the New Project endpoints, as before. Comment lines in
the editor file start with `#~`, not `#`, so a Markdown heading in the description survives.
`/fallback` and `/cancel` ask for confirmation in the CLI because both discard work (the
daemon does not ask). `/cancel` ends the chat after the session ends. Without a terminal and
without a flag the start is a skeleton, so scripts keep their old behaviour.
Alternative rejected: reading the description from the single input line (cannot hold
paragraphs).
