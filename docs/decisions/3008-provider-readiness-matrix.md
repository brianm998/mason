# 3008: provider readiness is checked per project and adapter

Status: accepted (task #3151).

"Every provider works for every project" is checked, not assumed. `agentbin::pair_readiness`
runs for each registered adapter against each project: denied ones are skipped (not a gap), the
rest must resolve a CLI, have an account, have the API host in a network allowlist and have valid
tier files. A failing pair raises a quiet `provider-gap:<project>:<adapter>` notice that says it
is a MASON bug unless the owner denies the provider; it never holds a project (the per-adapter
routing of #3149 covers that). A cargo test walks `ADAPTERS` so a new adapter missing its bin key,
host or account support fails CI.

Alternatives: computing in `alerts` on every scan (rejected: disk reads per scan; cached instead).
The client project page is deferred to a follow-up.
