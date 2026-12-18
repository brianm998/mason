# 3006: Projects card wraps tiles and stacks the placement control

The card's state tiles wrap (`WrapLayout`) instead of widening the card. The placement control has a `stacked`
variant for the card only; the global and task uses keep one row. Pause and Express go to the two bottom corners
of the band. Compose already wraps, so it is unchanged.
