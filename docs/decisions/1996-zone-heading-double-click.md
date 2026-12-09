# 1996: a zone heading's double click is the tile's double click

Context: only the Landed heading was clickable; the owner wants every heading to open its state's page.

Decision: the heading calls `tileDoubleClicked(state)` on the model rather than copying its rules,
so a lone task, the Landed page, an empty "failed" and the disconnected case follow the tile. A
single click does nothing (it does not reveal in the sidebar). States without a page get no handler,
cursor or hint.

Consequence: the phone strip is unchanged.
