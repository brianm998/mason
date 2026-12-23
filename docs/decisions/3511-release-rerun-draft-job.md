# 3511: a release also reruns the draft job that failed for want of a runnerless job's assets

**Context.** mason 0.1.2 (build 15): `macos-tarball-e2e` was "not acquired by Runner of type
hosted", then `upload` (`if: !cancelled()`) failed on the missing assets. That counted as a real
failure, so nothing was rerun.

**Decision.** Amends 3455. A run's failed jobs are rerun when at least one never got a runner
and every other failed job is the one `[release.steps]` maps to `draft`, by job name. The limit
of two reruns is unchanged. Rerunning it writes into the same kept draft, as `mason release
retry` does. The draft job is not treated this way when a job that a runner took started a
destination upload in the same workflow run: GitHub also reruns the dependants of a failed job,
and a destination upload that ran is never repeated automatically.

**Rejected.** Reading the job dependency graph (the jobs API does not give it); changing
`release.yml` so `upload` is skipped (protected, and it keeps a partial draft useful).
