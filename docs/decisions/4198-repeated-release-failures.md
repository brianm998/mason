# 4198: what counts as a repeated release failure

Status: accepted (task 4298).

- **Per train.** The task text says "skip the project"; the fix task and the alert belong to a
  train's build, so both rules are per train.
- **Counted:** a failed or unconfirmed build that reached the `build` step. Not one that failed
  only for want of a runner, and not a gate refusal; neither breaks a run. Running and cancelled
  builds say nothing. A ready build, or any build the owner cleared, ends the run.
- **Same failure:** the same set of failed `job:` and `destinations:` steps, leaving out jobs no
  runner took. An empty set equals nothing.
- **Fix task:** open means neither landed nor canceled. A canceled one leaves the repeat rule in
  force. A gate refusal with a fix task of its own is skipped for it.
- **Alert:** not newly raised while the fix task is open. Once raised it stays, even if a later
  build fails elsewhere (the train is then no longer put last), until a ready build or a clear.
