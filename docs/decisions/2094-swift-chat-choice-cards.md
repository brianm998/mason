# 2094: Swift chat draws choice cards and Tab takes the suggested reply

## Context
The daemon stores `offer_choices` as `choices` rows and `suggest_reply` as `suggestion` rows, and accepts `answers` (a card's row id) on an owner message. The Swift chat showed a `choices` row as muted text.

## Decision
- A card is a row type of its own; the answered state is derived from the transcript (an owner row after it), so a reopened session draws it right and no client state is kept.
- Only the newest unanswered card of an open session takes clicks. A click goes through the composer's queue (`submitAnswer`), so it is queued while a turn is in flight, and carries the card id; a card with an answer already queued is not clickable again.
- The suggestion is the newest `suggestion` row, else the open card's recommended label (not for a multi-select), and only while no owner row follows and no turn runs. Tab fills the empty draft and never sends.
- Option rows reuse `.pill` and `OptionSelection`/`MultiSelection`; the decision card's own option view stays as it is (it carries owner-steps markers this one has no use for).

## Consequences
The Compose client does the same in its own task; `[feature.chat-choices]` has `compose = "todo"` until then. The protected file `clients/features.toml` changes only by adding that table.
