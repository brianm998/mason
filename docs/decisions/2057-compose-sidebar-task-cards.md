# 2057: Compose sidebar task rows are the shared task card with the row's own content

Status: accepted (owner, 2026-12-09, for the Swift side in 2042; this is its Compose port)

The Compose sidebar's rows use the shared `TaskCard` in its fluid layout at the panel's width, not a
look-alike. The card's own fitted lines (chosen by size) would change what a row shows, so the card takes an
optional `body` that the sidebar fills with exactly the row's content; the card keeps the fill, the bar, the
badge, the click and the accessory slot. The meta line's give-way order (model, then usual time) is a pure
`MetaFit.choose` in core so it can be tested without a window; the progress cells are the card's bar, as in
Swift. The selected card gets a 2 dp accent ring instead of a tint, and the gap is a fixed 6 dp.

The Android phone's list is left as it is: it does not share the desktop composable (the Android module
depends on core only), so sharing the card there is a separate move of the card into a common module.

Not verified: the tests were not run in the authoring session.
