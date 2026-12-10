# 2067: Providers cards are dragged by a handle with our own gesture, not the system drag

Status: accepted (task #2259)

The Swift Providers page reorders cards with a `DragGesture` on a ≡ handle instead of
`.onDrag`/`.onDrop`. The system drag cannot hide the source card and only knows the card under the
pointer, so it could not give one visible copy, a placeholder that opens space, or a landing place
found in 2-D. The landing slot comes from `ProviderCards.dropIndex` (pure, in MonitorCore) and the
strip above it from `ProviderCards.stripState`; the Compose twin mirrors both names and the
identifiers.

The cards keep one order in the view tree and a custom `Layout` places them by slot, so the dragged
card's view (and the gesture on its handle) is never removed mid-drag; it is drawn invisible under
the dotted placeholder while an overlay copy follows the pointer. The pointer is tested against the
slot frames measured at the start of the drag (strips shown, order unchanged), which keeps cards of
different heights from making the landing slot oscillate.

Not verified: the live drag and its animation were not tried by hand; see docs/stages/s2292.md.
