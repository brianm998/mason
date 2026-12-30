# 4336: MASON puts the instruction files in the system prompt

Task 4587.

Claude Code sends `CLAUDE.md` in the first user message, which no cache breakpoint follows, so
every agent wrote its own copy. MASON now appends the files to the system prompt, which ends in a
breakpoint, and turns off the CLI's loading of them with `claudeMdExcludes`.

## Rules

- Carried: the owner's `<config dir>/CLAUDE.md`, then, only for steps that load project settings,
  `CLAUDE.md` and `.claude/CLAUDE.md` at the worktree root. A step in
  `reads_user_settings_only` never reads the worktree's files (decision 2313).
- The text has no worktree path, task number or time: the owner's file is named by its path,
  which is the same for every session of an account, the project's by its path from the root.
- All or nothing. The session is left to the CLI, with no exclusion and nothing appended, when
  any of these holds:
  - an `@` that starts a word, an HTML comment or front matter in a file (the CLI imports,
    strips or reads them);
  - a rules directory (the config directory's or the project's), or `CLAUDE.local.md`;
  - `AGENTS.md`, `AGENTS.local.md` or `.claude/AGENTS.md` in the worktree or any directory above
    it: with the `CLAUDE.md` excluded, CLI 2.1.358 loads these, which it did not before;
  - settings that already set `claudeMdExcludes`, or `CLAUDE_CODE_DISABLE_CLAUDE_MDS` or
    `CLAUDE_CODE_SIMPLE` in the session's environment;
  - a file that cannot be read as UTF-8 text, or more than 100,000 bytes in all;
  - a path with `*`, `?` or `\`, and Windows altogether.
- Paths go into `claudeMdExcludes` as they are. Escaping brackets or parentheses with `\` stops
  the CLI from matching them.
- The text goes in `--append-system-prompt-file`, a file beside `mcp.json`. CLI 2.1.337 and
  2.1.358 both take the flag. A session with nothing to carry keeps `--append-system-prompt`.
- A resume carries the files only if the last system prompt the CLI recorded for the session
  (`prompt_snapshot` in `<config dir>/projects/*/<session>.jsonl`) has every heading MASON would
  append. With the exclusion, a conversation that began without them is told on resume that the
  instructions are no longer present. No record means the CLI keeps loading them: at worst the
  text is sent twice.

## Trade-off

The CLI re-reads instruction files on a resume and tells the agent what changed. For carried
files it no longer does: the recorded system prompt is sent until the conversation is compacted.
