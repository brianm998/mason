# 1799: diagnosis contracts attach the state hook

Decision: replace `ownersteps::attach_hosts` with `statetools::attach` (which calls it) at the
three diagnosis builders. Alternative, a `read_only_contract_with` constructor, was left out
because the validator-carrying builders are few; a source test guards them instead.
