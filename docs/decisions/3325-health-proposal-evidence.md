# 3325 — Require evidence of overlap within a health finding family

A session can handle several unrelated findings. Using all handled keys
as aliases for each proposal let one long-lived task prevent unrelated
filings across sessions.

Use the finding recorded in each proposal log row, including for the live
list shown to agents. Keep the core family function. Within a family,
match task IDs from task-specific keys and explicit task references in
the body or evidence. Compare evidence paths using the existing proposal
locator parser so different line numbers can refer to the same file.
Exclude generated session and proposal references from task matching.

When only the family matches, link the first related proposal and keep
looking for a stronger match before filing. Two defects can affect the
same file, so retain the explicit `differs` explanation. This heuristic
cannot establish a common cause or recognize every informal reference.
It does not change the weekly cap or the general proposal checks.
