# 4283: pipeline agents do not load the owner's auto-memory index

Amends decision 0003. The owner's user-level settings, hooks and `CLAUDE.md` still apply to
their agents. The auto-memory index (`MEMORY.md`) that Claude Code keeps for their interactive
sessions of a repository does not, unless the project asks for it with
`[agent] user_memory = true` in its registration file (default `false`). The owner approved
this on 2026-12-28.

Why: the index is written for another purpose, and every agent session paid to cache it and to
read it again on each turn (about 6% of the weighted Claude token cost over the week to
2026-12-28), while few sessions opened a memory file and none wrote one.

One rule, no exception list: it holds for every session MASON starts through the Claude
adapter, the owner's chats and interactive steps included. Each session's `--settings` file
says `autoMemoryEnabled: false`, because `--setting-sources user` does not stop the index.

A rule that pipeline agents need belongs in the repository's `CLAUDE.md`.
