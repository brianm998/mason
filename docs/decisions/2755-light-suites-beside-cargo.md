# 2755: Start the light suites beside cargo-workspace

`fmt`, `clippy` and `client-conformance` need no result of the cargo suite but started only after
it. They now start with it, on their own leases (the broker still grants the `compile` slot), and
the loop takes each result at the suite's own turn, so reds, debts and notes are unchanged. A red
cargo suite that ends the round raises `stop`. A suite whose thread panics leaves no result and so
runs at its own turn: it is never counted green. When cargo is reused or proven, the light suites
run at their turn instead of pre-starting; that loses only the old early start in that case.
