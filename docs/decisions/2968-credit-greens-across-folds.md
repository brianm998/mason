# 2968: Credit test greens across base folds

Status: accepted

Decision: a green on tree T0 counts on T1 when the impact map sends nothing between them to the suite, and target reuse stays on despite known reds.
Evidence: the test step folds the base each round, so the exact-tree lookup missed every time develop moved; `green_across_fold` tests cover both outcomes.
