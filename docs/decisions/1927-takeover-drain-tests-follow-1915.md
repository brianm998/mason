# 1927: takeover_drain tests follow the shipped survivor rule

Decision 1915 made runs with a place survive a takeover, so five tests expecting a wait failed.
The tests change, not `update.rs`. Waiting tests use a run with no place. Test names are kept
because the known-red gate identifies them by name; `a_check_on_a_node_holds_the_takeover` is now
a misnomer (a node run does not hold) and may be renamed later.
