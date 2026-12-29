# 4124: how the nightly release scheduler acts

Task 4291. The order and start rules are decision 4034; this is what the daemon feeds them and
does with the answer (`crates/daemon/src/release_night/`). Settings are in docs/releases.md.

## Set by the task

- `[release_window] mode` is `off` by default; `watch` records only; `on` starts builds, and `at`
  no longer starts one by itself.
- A start the CI or the base would refuse spends no build number and is asked again after 10
  minutes, the same night.
- Tickets are counted from the last build that ended ready.

## Chosen here

- **A ticket is a task merge.** The count is the release accounting's merge-to-task rule, over the
  train's scope. A commit that belongs to no task does not count, so a train with only such
  commits is left out.
- **One start per train per night.** A start that spent a number, whatever became of the build, is
  the night's turn. A start refused without a number is not.
- **Only `at` stops.** `when_drained` and `after_run` keep starting by themselves in `on`; the
  scheduler also offers an `after_run` train its newest tested commit.
- **A pinned start keeps the trigger `after-run`.** The runner knows a pinned build by it; the
  other starts carry `nightly`.
- **The check before a start** is the gate itself, on facts read without recording anything. It
  covers CI and the base, not secrets or the version: a refusal there still comes from the start.
- **A start is written down first**, then made. After a restart, a start with no build record
  never happened and the train keeps its turn.
- **`watch` counts a would-start as running** for the train's usual length (an hour when
  unknown), so the recorded times are spaced as the real ones would be.
- The record is JSON in the store's `meta` table (`release_night`): this night and the one before.
