# 2310: Android Home mini graph

Decision: the phone Home uses the graph page's own drawing (shared `GraphCanvas`) at XS in a fixed 180 dp
scroll area, with the way into the full page moved to an arrow button instead of the whole row, so touch
scrolling cannot open the page. Height matches the desktop monitors' `MINI_GRAPH_HEIGHT`.
Rejected: adding Robolectric to the android module unverified.
