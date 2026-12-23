# 3526: when a retry may start a new release build

A new build pushes a tag and uploads again, so it must not follow from a passing failure.

- Only an answer that will not change (`Invalid`, `NotFound`) means the provider cannot
  rerun. A rate limit, an outage or a refused credential refuses the retry and records
  nothing: the owner asks again. A refused credential is included because fixing it makes
  the same rerun work.
- The new build's reason is kept in its trigger (`retry: <why>`): the notes field keeps
  only its last line, and an outcome error would show on a ready build.
- When no workflow's run has failed jobs (the draft step failed after green runs) nothing
  is asked for; the reply's mode is `recheck`, not `rerun`, and the failed steps are run
  again as before.
