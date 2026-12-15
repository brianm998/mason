# 2589: Compose owner-work badge

- Rules in core, drawing in app, same words as the Swift monitor (decision 2568).
- An empty `who` (older daemon) is not owner work.
- A stepless owner option opens a dialog with zero steps; Send is enabled and sends the plain answer.
- `openInstructions` keeps the state at once, so "waiting on you" works; it clears when the answer
  succeeds or the card's hash changes.
- Multi-select cards are unchanged (limit). `continuesLine` is called with no action until the card carries one.
