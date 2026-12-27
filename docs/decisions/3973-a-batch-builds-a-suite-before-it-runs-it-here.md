# 3973: A landing batch and its base run build a suite before running it on this Mac

Status: proposed (task 4153; `suites/**` and `landing.rs`, waits for the owner's approval).

## Why

A suite with a `build` was run without it by a landing batch on this Mac, and again at the merge
base. A `command` that needs what `build` made was red in both, so the red was excused as "also
failing at the merge base" and a fix task was filed for a develop that was fine. A real break could
be excused the same way. The change adds a build and removes no check.

## Decision

- Before a batch (and the post-land, revert and base-red-lift runs) takes its suites' slots, each
  suite that runs on this Mac and is not reused or already proven is built, once per build command,
  under a `compile` slot given back before the run.
- A failed build is that suite's red, with the end of its output, and nothing is excused for it. A
  red made only of such builds is treated as a build floor's red: the base is asked whether it
  builds, and the files the errors name are blamed.
- The base run builds in its own checkout. A failed build there is a red base with the build's
  first error, and is not cached as a baseline. No network or a stopped build gives no result.
- What was last built in a worktree is recorded in that worktree's git directory (tree and
  command), so the record goes when the checkout does. A build of another tree clears it.
- A batch's run that was bound elsewhere and ends up on this Mac is built just before it runs.

## Trade-off

The base run happens inside the suite's judgement, while the batch (or a test step) holds its
`test-suite` slot, so its build can wait for `compile` while that slot is held. Releasing and
re-taking the slot there would lose the run's place and cannot restore an exclusive hold. No
holder of `compile` waits for a test slot, so this cannot deadlock. A caller that already holds
`compile` asks for none.
