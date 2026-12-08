# 1842: Sidebar scroll target without animation

Decision: the sidebar's scroll-to-section (count tile click) calls `proxy.scrollTo` without `withAnimation`.

Why: the animated scroll does not advance in the unattended test windows, so two tests failed (stage s2067).

Trade-off: a tile click jumps to its section instead of animating there.
