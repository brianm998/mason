# 2895: Task graph board grouped by priority band

Decision: `place_board` lays strips out band by band (Urgent to Low, skipping empty priorities); in a band
the cluster strips run largest first, then that band's pool strips, one per project. Pools are keyed by
(priority, project), so folds (#2759) work per priority too. The board now fills `bands`, so no protocol
change; clients draw a band label column outside the group labels and darker, 2 pt band rules.
Alternative (band labels in the group labels' column) was rejected: both kinds of label need room at once.
See docs/stages/s3142.md for what was not verified.
