# 2313: read-only sessions load user settings only; no step env in argv

Review, explore, refine, diagnose, validate, triage, critique, judge and challenge sessions run
the Claude CLI with `--setting-sources user`. The worktree's `.claude/settings*.json` and
`CLAUDE.md` are what a develop agent wrote, so they do not shape the session that judges it. The
owner's user settings stay on (decision 0003). MASON's own guard hooks come in through
`--settings`, which is not a source and is kept. Develop, chat, health, steps, pipeline review and
release setup keep the CLI default.

The project's instruction file reaches those sessions from the base commit, fenced as data:
`AgentAdapter::reads_instructions_for(kind)` is empty for them, so `foreign_blocks` adds it
(`jobs::foreign_block`, used by `jobs.rs` and `refine.rs`). `prompts.rs` is unchanged.

The step-host launcher passes every environment variable as `--env-pass NAME` with the value in
the host's own environment; `--env K=V` is no longer written (the host still parses it for a host
an older daemon started). A name with `=` or NUL, or an empty one, is refused at spawn.

`host.kv` holds pid, child pid, socket and start time, and no launch argv or env, before and after.
Not verified: that project hooks run in `-p` mode; the change does not depend on it.
