# 2410: a read-only `git_read` tool

Status: accepted (touches `contract.rs`, a trust file: needs the owner's approval).

Read-only sessions have no Bash, but CLAUDE.md and the analyst instructions tell them to use
`git show origin/develop:<path>`. 72 refused calls in 57 tasks in a week.

Decision: a daemon-served MCP tool `git_read` with five fixed forms, parsed token by token and
run through `mason_landing::git` in the task's worktree. Nothing that can change a ref or the
tree is expressible. Offered to Explore and Review only for now, where the worktree is known.

Rejected: enabling `Bash(git show:*)` for read-only steps (a prefix allow-list is how `-c` and
`--output` slip in).
