# 2729: failed tasks get their own list in the home view

Status: accepted.

Failed tasks go in a new `HomeView.failed`, not in `attention`: `attention` drives the Stuck page,
the header count and the alerts, and failed tasks must stay out of them. The card comes from
`attention::card_of`, as on the task page, so the two never disagree.
