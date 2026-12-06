# 1674: the `github-actions` release provider

Status: proposed.

Decision: release builds on GitHub Actions are followed per workflow, found by workflow file, `head_sha`, tag ref and the time `start` noted, never by tag name alone. Required workflows decide the outcome through the one `classify`; best-effort ones (a store upload) only warn. Job and step names map to release steps through the train's table; `::release-step` log lines are display only. The provider has no publish operation: `delete_draft` refuses a published release and nothing writes `draft: false`.

Why: a reused tag name would otherwise latch onto an old red run (the start time and sha both guard it), and a log line is workflow-authored text, not evidence.

Consequences: the train table is in the `[release]` registration section until `.mason/release.toml` exists. `locate` and `resume` carry no start time. `delete_draft` has a check-then-delete window. The trait grew `RunSnapshot.warnings` and `Artifact.size`/`sha256`.
