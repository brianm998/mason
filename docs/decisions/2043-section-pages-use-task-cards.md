# 2043: Stage pages and the Landed page use the shared task card

Status: accepted (owner, 2026-12-09)

The stage pages list tasks as wide rows and the Landed page draws its own small cards. Both now use the shared task card (decision 2040) in a grid with a fixed 12 pt gap. These pages have no drag handle, so the size is chosen with - and + at the top right: one size per page, M by default on stage pages and S on Landed. Per-card controls (Skip testing) go in the card's accessory slot; page-wide buttons stay above the grid. On a phone the cards are one fluid column at the screen's width.

Swift/iOS first; Compose follows in its own task, Android has no stage pages.

Not verified: the tests were not run in the authoring session.
