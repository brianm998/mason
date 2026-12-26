# 3711: when a card grid moves

Task #3769.

- A grid animates only when its ordered task ids change. Text, progress, a window resize, the text
  zoom and a card size picked by hand place the cards at once.
- A change of rows and the automatic size that follows from it move together.
- The first list, another project and the first list after a reconnect are placed at once.
- More than `Motion.moveLimit` (150) moved cards are placed at once.
- A task that changes stage fades out of one list and into the other; no geometry is matched
  across lists.
