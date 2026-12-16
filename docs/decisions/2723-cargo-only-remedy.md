# 2723: Name the marker removal as the cargo-only fix

The fix agent deleted the non-cargo line of a wrongly marked script, which the weakening gate
refuses. Dropping the marker keeps every check, so the lint and the instructions now say so.
