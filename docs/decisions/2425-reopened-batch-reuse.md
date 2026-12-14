# 2425: a reopened batch reuses its results for the same head

A batch reopened after a restart keeps the suite results and the CI run it already has for the
same tree, and redoes only what was in flight and lost. The rule is #2033's: same batch, same
round, same tasks at the same heads, same tree; never for a stacked, forced or promoting batch,
a head change, or a cancelled run. CI runs are recorded per batch and commit (`batch_ci`), so
no record means a new run. The held-back members are recorded with the resume record so the
reopened batch reports them. Owner approval is needed (protected `landing.rs`).
