# 2947: Never push a GitHub run that holds no runner units

Status: accepted

Decision: `execute` refuses to push a run whose grant holds no runner units and has no lease to
ask with, and logs the caller that made the grant. Callers that had no lease now take one first:
`hostedcheck::collect_placed` (every check bound for GitHub, not only one a node gave back, which
covers `github_only` checks) and `suites::run::run_remote` (ledger re-runs and other suite runs
with no giver), both through `remote::grant_for_push`.
Evidence: on 2026-12-17 the reconcile adopted 35 checks dispatched with no units held.
