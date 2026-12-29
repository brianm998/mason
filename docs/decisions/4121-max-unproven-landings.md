# 4121: at most two landings without a verdict

Date: 2026-12-28. Status: accepted (owner's plan of 2026-12-27 to keep develop green). Task #4319.

## Decision

Under `verify = "after"` the key `max_unproven` (default 2, 0: no limit) caps the batches that
landed alone and have no green or red verdict (decision 4049). At the cap a task takes the
ordinary batch path and is tested before it lands. Below it, landing alone resumes by itself.

- The verdict is the base commit's (#4318), not a post-land run's: an unfinished post-land run
  settles nothing. A verdict on a commit settles every landing it reaches. `untested` settles none.
- Only batches that landed alone count, running ones included. A batch tested before it landed
  does not count.
- A fix for a red on the base lands alone past the cap, since it is what clears it. Land now and
  force are unchanged.

## Why

Nothing limited how many untested landings piled up. Of 34 such batches from 2026-12-24, 20 had
no green or red result, and a red among them was found late.
