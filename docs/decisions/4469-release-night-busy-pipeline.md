# 4469: the nightly release keeps out of the way of a busy pipeline

Task 4297. It fills the two inputs decision 4124 left unknown (`release_night/busy.rs`,
`busy_nights.rs`).

## Set by the task

- Busy: task work waits for GitHub runners, seen on two looks in a row; or, for a build that
  would push its version bump onto the base, a landing batch of the project is being tested.
- Still busy at the last safe start: the night is skipped and counted. After two counted nights
  the third does not wait for the pipeline. Only a build that starts ends the count. Runner
  room (decision 4201) still applies, and the owner's `first` request is never held.

## Chosen here

- **A look is a tick of the scheduler**, also outside the window, so the window's first tick has
  one before it. The last look is in memory: after a restart one more is needed.
- **The number of tasks** is the larger of the broker's runner waiters and macOS waiters.
- **A batch is under test** while it is open and its phase is not an ending. After it has landed
  (post-land runs) a bump makes it check nothing again.
- **"Would push a bump"**: the train's `branch_model` is `bump-commit`, and the build is not
  pinned or is pinned to the base's head.
- **The ticket wait comes first** and shows its own reason. Once it ends, the pipeline is judged
  as it is then; the two looks are about the runners and do not start over.
- **"In a row" is not "consecutive nights"**: a night that ends without a build for any other
  reason neither adds to the count nor ends it. Any build of the train ends it, the owner's too.
- **The count** is in the store's `meta` table (`release_night_busy`), since the night record
  holds two nights only. `watch` counts apart from `on`, and its would-start ends the count.
