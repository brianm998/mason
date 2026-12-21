# 3165: a task's runs take no gha-debt share

Status: accepted (task #3390).

A develop ad-hoc run was ranked with `debt()` to order it after test steps, which made it a debt payment and gave it a `gha-debt` share as large as its `gha` request, which the pool could not hold. Decision: ordering has its own flag (`Rank::after_tests`), and every `gha-debt` share is clamped to the pool.
