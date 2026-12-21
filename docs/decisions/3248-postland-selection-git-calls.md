# 3248: post-land selection uses a constant number of git calls

The selection reads the range once and tests each debt's commit against it, instead of two
`merge-base` spawns per debt. It only reduces git calls; the suites a post-land run picks and the
debts it pays do not change. The caller loop was not changed; its call rate is unmeasured.
