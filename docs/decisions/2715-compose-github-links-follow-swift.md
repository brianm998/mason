# 2715: Compose GitHub links follow the Swift rules

Decision: the Compose monitor uses the same link rules and labels as the Swift one (s2835): `github_links` first,
else the suite, CI and PR fields; chips from `active_github`. The logic lives in `clients/compose/core` so it is
unit-tested without a UI. The task card chip is its own clickable, so it does not open the task.
Active sessions' `run_url` is modelled but not drawn, since Compose Home has no such row yet.
