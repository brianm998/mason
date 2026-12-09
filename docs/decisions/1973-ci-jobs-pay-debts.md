# 1973: map the suites to CI jobs so develop CI pays debts

Status: accepted (#2153, s2198). Needs the owner's approval: `.mason/mason.toml` is protected.

Context: `record_ci_greens` only counts suites with `ci_jobs`; none had it, so the nightly run proved nothing and test debts could only be waived by hand (#1627).

Decision: map the six test-step suites to the job names of `.github/workflows/ci.yml`. The mapping only lets existing proof count: a suite is green only when every mapped job succeeded at a commit that holds the task's commit.

Left open: a known-red exception for ticketed failing exit scripts. It is not built; decide it after a nightly run shows whether `exit-scripts` jobs keep every debt open.
