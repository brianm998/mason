# 1952: Compose task graph adjustments and the Landed page

Task 2141. Decision: the Compose monitor follows the daemon's task graph (arrowhead at the
blocker, trailing "Landed N ›" cell, priority bands) and gets a Landed page from the `LANDED` view.

- Edges are drawn from the waiting task to the blocker (`GraphEdge.from`); the tip is on the
  blocker's card. Positions still come only from the daemon (`slot`, `lane`, `arc`, `bands`).
- The Landed page is one resizable column per project (width shared with the Landing page's cards),
  release headings (none for a project without release trains), newest-first cards that open the
  task, an "N older" footer and an empty state. The sidebar's Landed section `›` and a double click
  on the landed tile open it; the tile opens it whatever the section holds.
- Android phones do not share the screen: they show a pointer to the desktop monitor, so
  `clients/features.toml` is not touched (protected; the `landed-page` entry does not exist on
  this base because the Swift task has not landed it). It needs the owner's approval when added.
