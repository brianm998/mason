# 2684: an unfinished base run is no answer

Decision: a base run that stalled, timed out, starved or lacks its results file yields no
profile and no cached baseline. Exit scripts that never started continue, and if still unrun end
the step as no result (infrastructure), not red.

Why: an error must never stop the pipeline or be charged to the change (error-path audit).
Verdict logic in `suites.rs` and `suites/base_red.rs` changes, so it needs the owner's approval.
