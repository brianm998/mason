# 1991: zone headings stack the tile icon over the full name

Context: the vertical graph's heading drew a small icon beside a one-line label that was cut
("Developin..."), and the icon ignored the text zoom.

Decision: one stacked layout everywhere: the tile's `StateIcon` above the full name, which wraps.
The geometry takes the text zoom, reserves two text lines, scales the heading column and makes a
vertical zone at least as tall as its heading.

Consequence: headings are taller (56 pt at zoom 1) and the horizontal graph's cards start lower.
