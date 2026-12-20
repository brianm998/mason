# 3125: a restart keeps a suite run of the same tree under another command

Decision: the attempts file records the tree and the command apart. After a restart a run of the
same tree is attached to (or its collected result taken) when it was asked for the same
selection and left out no test the current command runs; otherwise it is cancelled as before.
A run of another tree is always cancelled and never credited.

Why: skip lists and selections move with develop and the ledger, so one hash of both threw away
25-40 minutes of finished work at every takeover.

Not decided here: a follow-up run of newly wanted tests, and crediting passes across trees.
