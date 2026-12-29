# 4139: A session's resolve-ahead merge is built before it is kept

Status: accepted (#4422)

Landing took a session's merge resolution when no conflict marker was left and no landed line was dropped. Two resolutions on 2026-12-27 did not compile, and their batches (#2541, #2549) found it.

- `[resolve] check` in `.mason/landing.toml` is a command (mason: `cargo check --workspace --all-targets`). Without it nothing changes.
- It runs only for resolve-ahead, only when a session made the resolution and one of the files it was given ends in `.rs`. It runs in the resolve-ahead worktree, on this Mac, holding one `compile` slot taken in the ordinary order, and stops when the task leaves landing. Assembly's own resolutions are built by their batch.
- A red build goes to one more session with the compiler's first errors. It works under the same gate and dropped-line audit as the first, so it may edit only the files that conflicted. A break in another file is therefore not repaired here; the task goes back to development with the errors.
- A check that could not run decides nothing: the resolution is kept and the task's message says it was not built. "Could not run" is: no slot within 30 minutes, stopped, out of time, a Mac that only coordinates, or a failure with no compiler diagnostic (`error[...]` or a `-->` line), a killed compiler or a full disk. The cost is that a command whose errors have neither mark never refuses anything.
- The owner is not asked about a resolution by resolve-ahead itself, so no ask can come before the check.
