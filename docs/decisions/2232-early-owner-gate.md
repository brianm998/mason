# 2232: Ask the owner before the test step, and approve the protected hunks

Decision: the owner gate for a `holds = "owner"` project runs before the test step as well as at landing, because the question does not depend on anything between submission and landing. The approval is keyed by a hash of the protected files' changed lines only, so a rebase or a review round on other files does not void it; weakening findings keep the exact-diff hash. Landing keeps its gate as the last check, so nothing lands unasked if the early gate was skipped or the protected hunks moved.

Unverified: behaviour on the monitor and on a real project with many review rounds; a rebase that rewrites protected lines asks again.
