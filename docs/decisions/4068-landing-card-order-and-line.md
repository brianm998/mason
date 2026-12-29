# 4068: the daemon orders the landing cards and writes their line

Date: 2026-12-27. Task #4280. Approved by the owner on 2026-12-27.

The daemon, not each client, supplies the order, the short line and the progress figure, so that
every client shows the same.

- Order: running batches first (post-land, then promoting, then by id, the order they formed in),
  then finished ones, newest first. Every running batch is sent.
- `card_text`: one line of at most 60 characters in plain words, from the current step, its
  progress and its wait. No plan note, file list or second sentence.
- `card_progress`: (step index - 1 + the step's done/total) / steps. It may fall when a red batch
  starts another round; that is not smoothed over.
- `mode_error`: the settings error in its own field. `mode` still carries it for older clients.
