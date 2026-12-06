# 1682: hold landing when the running build cannot read the base's config

Decision: for the `[self]` project, a refused base landing configuration with a newer daemon build
available holds the queue (one alert) and makes the update urgent, instead of failing tasks.
Why this is not weakening: nothing lands while the file is refused; tasks only wait. No gate,
limit or verdict is loosened. If the updated build still refuses the file (the running commit
changes, so no newer build is known), tasks fail as today. Unknown keys are still refused.
Urgent rules (unchanged): an urgent planned update is not held behind task work, builds at once,
then drains: it waits for running checks and landing batches (any project) to end before the
takeover; in-flight checks without a call id restart. Checked at the channel look, and once at
hold start.
Not verified: the wait behind another project's batch is still bounded only by that batch.
