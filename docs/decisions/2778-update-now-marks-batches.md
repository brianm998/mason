# 2778: Update now marks the batches it abandons

Decision: the Update now path of the drain writes the resume record of every blocking batch as
skipped (shared helper `reopen::mark_not_to_reopen`), so a restart does not reopen what the
owner dropped. Other takeovers keep reopening (#2033). Alternative rejected: a separate
"dropped" table; the resume record is what `classify` already reads.
