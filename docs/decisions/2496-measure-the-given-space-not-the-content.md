# 2496: Measure the space given, not the content drawn

A view whose layout depends on its own measured size must not be the thing measured. The phone
tab root reads the size of a background that fills the proposal, keeps one size for the whole tab
view, and the split lets the detail pane take the remaining width. Rejected: a GeometryReader
around the TabView (shrinks to the safe area, so the tab bar would not extend under it).
