# 2164: unapproved workflow edits are placed on a node or wait

Decision: a run whose task edits `.github/workflows/**` without the owner's approval is never placed
on GitHub (the overlay would show it the base's workflows); it goes to a node, else waits. The overlay
is unchanged, so no trust is widened. Alternative rejected: treating the red as a send-back, which
sends a developer a failure they cannot fix.
