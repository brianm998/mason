# 1681: build and unit checks place on a warm host first

Decision: `build` and `unit` checks are placed last host, then node, then this Mac, then GitHub,
and are not sharded; `tests`, test steps, the submit gate and landing keep their placement.
`remote` mode still sends them to GitHub. The choice is made in `place::warm_place`, a pure
function, so a table test covers it. No gate, limit or trust file (`suites.rs`, `resources`) changed.
