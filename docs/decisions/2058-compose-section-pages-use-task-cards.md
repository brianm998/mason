# 2058: Compose stage pages and the Landed page use the shared task card

Status: accepted (owner, 2026-12-09)

The Compose desktop monitor follows decision 2043: its stage pages show the shared task card (decision 2041) in a grid with a fixed 12 dp gap, sized with '-' and '+' at the top right (one size per page, M by default), with per-card controls in the card's accessory slot and the page-wide buttons above the grid. The Landed page's cards are the shared card with one size for the page, S by default.

Approve on the Proposed page is always the accessory's pill rather than the card's own Approve line, so it shows at every size (the card has room for its line only from XL) and only once. The grid's columns come from the pure `TaskCardGrid.columns`, because the page already scrolls and a lazy grid cannot sit inside it.

Not verified: the tests were not run in the authoring session.
