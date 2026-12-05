# 1648: The release provider interface

Status: accepted (task 1687).

## Decision

Every way of building a release implements `ReleaseProvider` (`mason-adapter-api`). There is no publish operation: destinations are evidence checks, and the owner publishes outside MASON. `outcome` returns observed `RunEvidence`; the pure `classify` maps it to one of the five outcomes, so providers cannot disagree. `delete_draft` takes who asks (`Owner` or `RunnerFailedBeforeUpload`); a published release is never deleted. `classify` lives in adapter-api, not a new `crates/releases`, to avoid workspace churn with #1688/#1689 (a departure from decision 1644's names).

## Consequences

GitHub, GitLab, Jenkins or Buildkite providers need no daemon change. `[release] kind = "plugin:<name>"` selects a plugin provider.
