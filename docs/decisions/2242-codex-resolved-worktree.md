<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 2242: Codex gets the resolved worktree path and its git dirs

Status: accepted (task 2539, stage s2467).

Codex's `workspace-write` sandbox refuses a writable root containing a symlink, and MASON's data
dir is one. We pass the canonical path as `-C` and `cwd`, and `--add-dir` the linked worktree's
gitdir and common dir for write steps so `git commit` works. We do not set
`allow_symlinked_codex_home` (that is for CODEX_HOME). The refusal text is reclassified in the
Codex dialect as an environment failure that neither owner nor agent can answer.
