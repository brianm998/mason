# 3068: the develop check bundles its quick GitHub suites

Decision: a develop `run_check` whose quick suites go to GitHub sends them as one hosted run per
`checkbundle::plan` bundle, and reads each member's result, log and evidence back under its own suite
name. The node path keeps separate runs.

Why: five to seven runner jobs per check, each paying checkout and cache restore for seconds of work,
held the account's 20 runners (233 task-hours of waiting over 2026-12-15..18).

Consequence: one `gha` unit per check for the quick suites. Member logs are written as
`<run id>-<suite>.log` beside the bundle's own log. No gate, guard or protected file changes.
