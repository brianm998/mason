# 2779: Land now on a batch member is per task

Decision: Land now pressed on one member of a running batch lands that member alone; it no
longer stops the remaining verification for the others. It stops the batch only when every
member has the mark. Why: on 2026-12-16 two presses would have landed two untested members
with them. This changes landing verdict logic; the owner approves it.
