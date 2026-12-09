# 1948: send blockers and a summary with each graph card

The hover panel needs facts the layout does not hold, so the view builder reads them from the
task map and sends them on `GraphNode`. Landed blockers are not nodes, so `needs` is the only
place a client sees them. The summary is cut on the daemon side so every client shows the same text.
