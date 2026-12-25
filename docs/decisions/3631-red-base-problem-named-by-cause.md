# 3631: a red base's problem is named by its cause, and may be diagnosed again

Status: accepted (owner-approved plan of 2026-12-22, task 3816). Amends decisions 3133 and 3510.

The key of a red base was `base:<project>:<newest commit>`, so every landing made a new problem and
paid for a new diagnosis, until the day's cap left the card with nobody on it.

The last part of the key is now a cause, `<commit>.<hash>`:

- push runs red: the hash is over the jobs of the first red, the commit is where that red began.
  It is kept while at least one of those jobs is still red (also while the next commit's runs go
  on). A red after a green has a new commit, so a new key.
- only a full run red: the workflow and commit of that run. A newer red full run is a new key,
  even with no green between.
- push runs red with no failed job to name: kept until the push runs read green.

A `base:` key gets another diagnosis when the last one ended with no verdict, or was applied, every
fix task has ended and a run on a commit holding their merges (all closed with no change counts too)
is still red for the cause. At most 3 per key, inside the daily cap; then the card says "3 fixes did
not clear it" and it is the owner's. The owner's Fix passes both limits. Other kinds of problem keep
one automatic diagnosis per key.

Waiting and applied rows under an old commit key take the cause's key when that commit lies between
the start of the red and the newest commit.
