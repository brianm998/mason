# 2982: the post-land run runs what the landed range touched

After every `verify = "after"` landing the post-land run took every suite of the batch, clients, exit and post-land tiers whole (8 runners, 22-48 min), even for a docs-only landing, and `post_land_revert` was unset, so #3027's auto-revert did nothing.

`landing::post_land_selection` now picks the suites from the folded range's diff (first landing's parent to the tip) through the impact map, as the batch does (`add_exit_tier` for the exit tier, which a docs-only range skips). It adds the suites owed by open debts whose landed commit is in the range (the debt's scope suites and the `suite:` lines of its owed list), and drops a suite already proved whole on the tip's tree (the green store, #3124). An unreadable range runs every suite. After a green run the debt-settle loop is asked to look, and closes the debts on the greens the run recorded. The whole run stays with the nightly.

`.mason/landing.toml` sets `[on_red] post_land_revert = true`.

Trust: `crates/daemon/src/landing.rs` and `.mason/landing.toml` are protected; the owner's approval is needed.

Not verified: the debt-settle path after a real post-land green (covered by the `a_green_post_land_run_pays_those_debts` test only); owed `exit:` and `test:` lines are not run by name, their suite runs whole.
