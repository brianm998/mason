# 3712: when the card grids move

Task #3770.

- Home's stage lists and the stage pages place their cards in one layout, in the rows and columns they
  had before, so that a card that changes row keeps its state and can slide.
- Cards slide when the same grid changes its cards, and a card new to the grid fades in. A removed
  card goes at once.
- A new width, card size or text zoom places at once, as in the graph (3655). This includes a card
  size that Auto changes because the count changed.
- Another project and the first view after a reconnect place at once. The sidebar and Home each record
  the connection their view came from (`sidebarFrom`, `homeFrom`), so that another view arriving first
  does not count.
- More than `Motion.moveLimit` moved cards are placed at once.
- A folding list keeps the share of the page it had, so that its cards do not change size while they
  go. It is clipped only while it moves.
