# 3483: Codex is told the commit trailer through `developer_instructions`

**Context.** Claude Code tells its model to sign commits with its name. Codex commits carried the
sign-off alone, and a launch without `-m` did not know which model would run.

**Decision.** A writing session gets the line as `developer_instructions`. A new session with no
usable model is given the catalogue's first offered one with `-m`, so the name and the model agree.
A resume keeps the thread's model and reads its name from the session file. An unknown model is
named `Codex`, never guessed.

**Rejected.** The preamble (a resume's stdin is the note alone); Codex's own `git_attribution`
(it names no model).

**Limit.** Nothing checks that a commit carries the line.
