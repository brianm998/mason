# 3559: the base-branch watch reruns jobs that never got a runner

Task 3814, owner-approved set of 2026-12-22 on red bases nobody fixed.

- Only GitHub's annotation "not acquired by runner" counts. A job cancelled by a concurrency group also has no steps.
- A run is rerun only when every job of it that did not pass is such a job, and only for the newest push commit the card counts and the newest finished full run.
- At most 3 reruns per run, at least 15 minutes apart. A rerun made by someone else (the attempt number moved) counts, and the 15 minutes start when it is first seen. A refused request counts too, so a token that may not rerun ends in the alert instead of waiting for ever.
- While waiting the card is `rerunning`; after the third miss it is `unknown`, with one alert per project. It is never a red base (no freeze, no problem diagnosis) and never green: only a passing rerun is.
- The release gate, landing and the update channel keep their own judges.
