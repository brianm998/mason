# 1654: A land batch running suites has its own silence limit

Status: accepted

Context: #1655 and #1643 tripped `stuck:host` during a normal land run. The suites run
for hours without output, and the 30-min `host_silent_ms` applies to every step.

Decision: a silent host of a Landing task whose batch is in `verifying` or `red` is judged
against `suites_silent_ms` (240 min, `[health] suites_silent_m`). It is the same test as
decision 1601, with a longer limit. Develop and test steps keep 30 min.

Consequence: a batch silent past 240 min is still reported. The restart guard keeps
`host_silent_ms`; it is a retry rule, not a finding.
