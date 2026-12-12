# 2179: promote the verified SHA from a clean worktree; merge PRs by SHA

Decision: landing pushes the commit it verified, not whatever the integration worktree's `HEAD`
is at push time. Anything that runs there after the verdict (a suite, a generator, a resolver)
could otherwise move `HEAD` or dirty the tree and have it promoted unreviewed. At promote time
`HEAD` must equal the verified commit and `git status --porcelain` must be empty, else the batch
ends with a note naming the extra commit or the paths and nobody is blamed. In the pull-request
modes `merge_pr` carries the SHA (GitHub answers 409 when the head moved) and `finish_pr` first
makes sure the base tip is in the PR head, folding and re-checking if not, so the host's own
base+PR merge commit never lands untested.

Why strict on untracked files: a looser rule would let a suite write files that are not in the
commit that was tested. If a project's verification leaves untracked files, add ignore rules.

Touches `crates/landing/**` and `crates/daemon/src/landing.rs` (protected): owner approval needed.
Unverified: untracked files left by real batches (see docs/stages/s2404.md).
