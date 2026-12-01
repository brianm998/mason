# 1408: Crashes from released apps become proposed tasks

Date: 2026-11-28. Stage: [s1418](../stages/s1418.md).

## Context

MASON takes in tracker issues and CI failures, but a crash in a released build became a task only when somebody noticed it.

## Decisions

1. **Sentry first, read only.** It has a REST API a token can read. Crashlytics needs its BigQuery export and Google authentication, which nothing here has, and its alerts are not in the export; it is left for a later task.
2. **The service is configured in the project file** (`[services.crash]`), not in the repository's definition: it names an account and a token reference, and a change to the repository must not be able to point the daemon at another service.
3. **Always proposed, always outside trust.** An exception message is written by whoever can send an event. `[proposals] outside_normal = "queued"` does not apply: no crash report starts an agent without the owner.
4. **The daemon writes the body.** Outside text is flattened to single lines, capped, and put in indented blocks or after a list marker, so it cannot start front matter or a line of its own. No `run_on` or `explored` claim can appear, and the filing rules did not need to change.
5. **Its own filing path, not `proposals::file`.** That one files for an agent: owner-agent trust, evidence naming a file, a similar-title duplicate check. Two different crashes often have similar titles; here an issue is known by (project, source, issue id). The proposal row (source `outside`) and the `per_day` cap are shared, as is the refusal during a rollback cooldown on MASON's own project.
6. **One task per new issue and per regression.** A regression is named by the time of the issue's latest `set_regression` activity, so it stays the same on every look. The issue is recorded only after its task exists.
7. **Only issues the service calls new or regressed.** Turning the intake on does not file the whole backlog of ongoing issues.
8. **A release names a commit only by a commit id or a tag** (the release's last commit or `ref` if it is a hex id; else the tag `ref`, the version, `v<version>`, and for `app@1.2.3+45` the forms of `1.2.3`). A branch name is never resolved. Nothing is fetched.

## Consequences

- Crash text reaches a prompt only as an outside task's text, and only after the owner approves the task.
- A burst of new crashes fills at most the daily proposal cap, which crash tasks share with agents' proposals.
