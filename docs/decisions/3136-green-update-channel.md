# 3136: masond updates only to a develop commit proven green

Decision: a new update channel `green:<branch>`. Its candidate is the newest commit of the branch
that the test record shows green for `cargo-workspace` (post-land run or full test), counting a run
that is red only in known-red ledger tests (`suite_skip_green`) as green. An urgent range may go on
the suites its own range selects (`cargo-workspace`, `cargo-unit`, `lint`) before the whole run.
`--sha` and Update now are unchanged. `branch:develop` still works; the owner switches update.toml.

Why: between 12-12 and 12-19 masond took over 65 times to commits nobody had tested, abandoning 41
landing batches; on 12-14 a base landing.toml the running daemon did not know failed 28 tasks in 30 s.

Not decided here: how the urgent range's own suites are selected by the impact map (the lookup
uses a fixed suite list), and whether the 200-commit look-back should be configurable.
