# 2059: Compose Landing shows tasks as cards; the drag edge sets how much they show

Status: accepted (owner, 2026-12-09)

The Compose desktop monitor follows decision 2044: on the Landing page every task of a project's
card (batch members, planned groups, the queue) is a shared task card at the card's inner width.
The size follows the width (M, L, XL, XXL at 260, 340, 440 dp), so the drag edge is the only size
control; there is no '-' or '+'. The right edge draws a grip line like the sidebar divider; the left
strip stays invisible and working. Home's Landing list uses the same cards at S.

The inner width is computed from the kept card width (less the two drag strips and the padding),
not measured, so the size is the same pure function the tests check. The project card's row is
sized to its intrinsic height so the drag strips span the card.

Not verified: the tests were not run in the authoring session.
