# 4476: who writes a project's `[ci]`, and when

The owner approved (2026-12-28) MASON writing `[ci]` into the registration after their yes in the CI
setup chat.

- The agent proposes (`connect_ci`) and supplies only a workflow file name. The daemon takes the
  repository from the git remote and the token reference from the registration's own
  `[remote_runs]`, `[host]` or `[tracker]` for that repository, in that order. `api` is copied from
  that section only when it is not `https://api.github.com`; `poll_s` is 60.
- No proposal unless the base branch's runs can be read with those values.
- Only an owner's message applies it: "Connect CI" clicked on that proposal, or typed while it is
  the newest card; or `--connect`. An agent, a viewer, an older proposal or another card with the
  same label does not. A paired device cannot apply a section with a non-default `api` (a guard key).
- A registration changed since the preview gets a new preview instead of a write.
- An existing `[ci]` is never replaced.
- Nothing else is written: no landing mode, `[remote_runs]` or freeze setting.
