# 4201: a night's release starts only when its runners are likely to be free

Task 4295. Code: `crates/daemon/src/release_night/runners.rs` and `short_of` in
`crates/core/src/release_night.rs`. Adds to decisions 4034 and 4124.

## Set by the task

- A train's need is, per platform, the median peak of its last five builds, the peak taken over
  all of a build's runs together. No kept build: unknown, and it runs alone.
- A full CI run counts at the cap it was started with.
- Short of runners: wait and be looked at again; at the last safe start, carry to the next night.
- Counts older than 10 minutes, or unreadable: one release only.

## Chosen here

- **The shortage rule is in the planner**, so it also holds the first release of a night, which
  decision 4034 started whatever was free.
- **Two pools are checked**: the macOS ceiling, and the whole account's, which macOS jobs take
  from too.
- **Median of an even number of builds** is the higher of the two middle ones.
- **A full run's cap is not added twice.** Its own jobs are among the account's "other" jobs, so
  only the part of the cap they do not show is added, after taking off the running releases'
  needs. Unrelated jobs of the account can stand in for a full run's and hide up to that much.
- **The full run's macOS cap** comes from the schedule's settings (`max_macos_runners`, else half
  the ceiling; 0 when the macOS legs were left out), since the broker keeps only the whole cap.
- **A release started under 5 minutes ago** has its need held back, because its jobs may not be
  in the counts yet. This can count it twice for a few minutes, which only delays a start.
- **A repository that cannot be read** makes the counts unknown, even if the others can.
- **Job times are read from the provider's memory**: the jobs it read while following the build
  are kept for the process, so no further GitHub read is made. A daemon restarted between a
  build's end and the next look keeps nothing for that build.
- **Only the GitHub Actions provider reports jobs.** A script or plugin train has no need kept
  and runs alone.
- **The night's line says the counts are unknown only while a release is up for a turn**; with
  none to build they bear on nothing. A held or skipped train is not up for a turn.
