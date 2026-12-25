# 3627: what a release run shipped is recorded as build steps (task 3758)

**Context.** A failed build's record held only the reason text of its failed jobs, and nothing
about the destination jobs that had succeeded.

**Decision.**
- When a run ends badly, the runner records `destinations:<name>` and `job:<name>` as ordinary
  release steps: done when it succeeded, else failed with `not uploaded`, `not known` or the
  job's reason. No new event kind or store column.
- A client says "uploaded" only for a done `destinations:` step. With none recorded it says the
  upload is not known, except for `failed-before-upload`, where nothing was uploaded.
- A build is a draft to publish only when its outcome is `ready`, whatever its visibility says.

**Consequence.** A build that succeeds first time records none of these steps. Release steps are
matched by exact name (`resume_from`), so the added names do not change what a restart does.
