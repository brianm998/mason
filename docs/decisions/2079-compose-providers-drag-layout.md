# 2079: Compose Providers cards are placed by a custom Layout during a drag

Status: accepted (task #2260)

The Compose Providers page follows the Swift page (decision 2067): a card is dragged only by its ≡
handle, the landing slot comes from `ProviderOrder.dropIndex` (a 2-D hit test, pure, in `core`) and the
strip above it from `ProviderOrder.stripState`.

The cards are children of one `Layout` in their order, keyed by name. During a drag the layout places
them by slot in `ProviderCards.move(names, from, to)` order, puts a dotted placeholder of the dragged
card's size in the landing slot, and places the dragged card itself at its starting place plus the
pointer's movement, at a raised `zIndex`. The dragged card is never removed from the tree or copied,
so the gesture on its handle keeps running and only one copy shows. The other cards and the strips
slide with an `animatePlacement` modifier (the Compose sample's pattern: `onPlaced` plus an animated
`offset`). The `FlowRow`/`Column` pair is gone because they cannot place a child outside its slot.

The pointer is tested against slots the layout computes with the strips shown and the order not yet
changed, as the Swift page does, so cards of different heights cannot make the landing slot swing.

Not verified: the live drag and its animation were not tried by hand; see docs/stages/s2304.md.
