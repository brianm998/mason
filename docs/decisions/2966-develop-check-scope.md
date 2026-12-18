# 2966: a develop check runs the diff's pick on one runner

Summary: `run_check` never runs the cargo suite whole, takes one runner, and its exit-script passes are evidence for the test step.

Develop checks held the most GitHub runners and sometimes ran `cargo-workspace` whole, while the
test step could not credit exit-script passes from a check (`evidence_of` returned nothing under
`MASON_EXIT_CACHE`). The cache is keyed on the tree, so its passes are passes on that tree; they now
count, except where the scripts' cargo parts were left out because the cargo suite ran beside them.
`full: true` widens the exit scripts only. Preferring a node within `[order] node_prefer_pct` of
GitHub is decided by `checkscope::node_wins`; wiring it into placement is left open. Protected
paths (`suites/**`) need the owner's approval.
