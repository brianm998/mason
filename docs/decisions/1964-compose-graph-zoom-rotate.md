# 1964: Compose graph scale scales cards only; vertical is a transpose of the same layout

Status: accepted (task 2146).

The daemon's `slot`, `lane` and `arc` stay the only layout input. Vertical swaps the axes in the geometry
(and flips the edge routing through the same code), so no client layout decision is added. Card size
changes the card rects, not the gaps or headings; more text appears with size (title lines, then status
text, then a project line). The hover panel is a popup that tracks the pointer over card and panel, since
`TooltipArea` closes when the pointer leaves its anchor. On Android the panel opens on long press.
