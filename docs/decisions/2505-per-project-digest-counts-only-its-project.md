# 2505: a per-project digest counts only its project

Context: each project's digest section repeated the global triage, challenge, shadow-routing and
debt figures, and listed another project's flakes.

Decision: filter triage and debt rows by project; show the global challenge and shadow-routing
blocks only in the unfiltered digest; store the project with each flaky row and filter on it.

Consequence: a consumer that read `challenges` or `shadow_routing` from a project's digest now
gets null and reads the unfiltered digest instead.
