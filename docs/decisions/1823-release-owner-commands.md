# 1823: the owner's commands on the release runner

Decision: every way the owner starts, stops, retries, follows or clears a release build is one owner-only route plus one `action` of one protocol arm, and each refusal is a status and a sentence.

Choices:
- **One path in.** The CLI, the monitor and the later start paths (#1699, #1700) call the same functions in `releases/commands.rs`. The routes check `owner_only` before anything else; the viewer gets 403 naming the action.
- **Refusals before records.** Checks that need no number run first (a build in progress, the typed version against the plan, nothing landed since the last build). They record nothing. A gate refusal inside the runner still spends its build number (decision 1791); the reply says which.
- **Pause before `build`.** `start` runs the steps up to the tag on the request's thread so a gate's reason is the reply, then hands the lock to a thread for the build. A restart resumes it from the events.
- **Empty builds.** "Nothing has landed" is the local base having only MASON's own release commits since the newest build that got past its gates. `--allow-empty` builds the same code under the next number.
- **Retry is the runner's rule.** `failed-after-upload` with a provider run re-runs the failed jobs into the same record; anything else is a new build of the same version with the next number. clear-failed deletes only the kept draft (`DeleteBy::Owner`), never the tag, and marks the build `discarded`, which is what makes its jobs no longer re-runnable.
- **Dry run records nothing.** It runs the gates and the provider's plan, and a build with uploads skipped only where the provider has a safe one (`start_dry_run`). The normal command is never run in its place.
- **Last attempt in memory.** One entry per train, replaced by the next attempt, cleared by a start that is not refused. Not durable: the records are.
- **No CI judge yet.** The production judge reads the base-red state and the owner-action secrets; a sha's CI is `Unknown` until a source is wired, so a start needs `--ci-override` with a reason.

Not verified: see `docs/stages/s2048.md`.
