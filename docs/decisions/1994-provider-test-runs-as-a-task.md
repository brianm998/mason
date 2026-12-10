# 1994: provider test resolves the CLI and credentials as a task does

Decision: with no `--bin`, `<ADAPTER>_BIN` still wins (it is an explicit owner setting); otherwise the CLI is the projects' binary (pinned project, then listing project, then any, by name), then `PATH`. A credits account's env file and key-only rule come from `Account::session_env`, shared with `jobs.rs`.

Why: the test must fail or pass for the reasons a task would; a test that passes on the plan's login while the credits key is missing proves nothing.

Not verified: the monitor's Test button under launchd.
