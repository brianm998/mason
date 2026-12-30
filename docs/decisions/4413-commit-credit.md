# 4413: every agent commit names its model, and a model that cannot gets no work

**Context.** 3483 told Codex its trailer and checked nothing. A local model behind the Claude CLI
was credited as `Claude Code`; opencode, copilot and agy were told nothing.

**Decision.**

- A commit ends with `Co-Authored-By: <model> <email>`. The adapter says who names the model
  (`AdapterDesc::credit`, no default). An account of a local model, or of an adapter that serves
  many vendors, must set `co_author` in `providers.toml`; without it the account takes no session.
- `submit_change` reads the trailers with git and refuses a session's commit without one, with the
  line and the command. A local model's commit counts only with an account's `co_author`.
- A vendor's bare name (`Claude Code`, `Codex`) counts only when the run's model is not known.
- Below a merge only the tip is asked for; the others are noted in the run's progress.
  Rebuilding a resolved merge is a worse risk than a missing line.
- The batch fix agent and the conflict resolver are not sent back: MASON adds the line, rebuilding
  their commits over the same trees.
- `[agent] commit_credit = "off"` stops the instruction and the check, not the account condition.

This supersedes the **Limit** of 3483.

**Rejected.** Matching the trailer by text (git reads trailers); a default `credit` for adapters.
