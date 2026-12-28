# 4034: how the nightly release scheduler orders and starts trains

Task 4290, the first of the ten tasks for one nightly release scheduler (owner, 2026-12-27).
The rules are in `crates/core/src/release_night.rs`.

## The rules the task set

- Order: the owner's `first` requests, then priority, then trains with no ticket expected before
  their last safe start, then score (tickets plus 10 per day since the last ready build), then
  project. A train marked to go last follows every other train without a request.
- A train with no tickets since its last ready build is left out. A skip or a hold is listed.
- One release at a time. A second needs both runner needs known and enough free macOS runners.
  None starts beside one of the owner's.
- A `first` request waits for neither a ticket nor a busy pipeline.

## Choices made here where the task was silent

- **Done** means the train has a ready build made since tonight's window opened. It does not
  build twice in a night, even if more tickets landed, and even on a `first` request.
- **Stacking** covers every train that can still build tonight, in order, back from the window's
  end. The stacked time is when a train stops waiting for its ticket. The hard limit for
  starting at all stays the window's end less its own length, so an overfull night starts early
  trains at once and skips none ahead of time.
- **A waiting train keeps its slot.** A train behind it starts only if its usual length ends by
  that slot, or there is known room for both. Without this the later train could cost the
  waiting one its night.
- "Expecting a ticket" means due no later than the train's last safe start; a later one is not
  waited for. An overdue one still is.
- A running release already holds its runners, so only the newcomer's macOS need must be free.
  For two starting together, the sum must be.
- A train whose own release is running waits. Outside the window `night` is the next to open.
- `busy_nights` is carried but no rule reads it yet.
