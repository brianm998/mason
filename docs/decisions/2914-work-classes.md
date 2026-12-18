# 2914: a work class orders every queue ahead of priority

Summary: the class (release, landing, test, develop, maintenance) sorts before band and priority; maintenance is never promoted and keeps one guaranteed runner.

**Decision.** `Rank` orders by person-first, class, band, priority, start, id. The class order is the owner's
(release, landing, test, develop, maintenance) and is set by `[order] classes`. Urgent is first within its class,
not across classes. Holding promotion lifts only test and develop requests, to the landing class's place.
Maintenance work (maps, nightly, scheduled commands) is never promoted and instead is guaranteed
`[order] maintenance_min` runner units (default 1) so it cannot starve.

**Why not keep promotion for maps.** After 600 s a map was ranked above all task work, which is the opposite of
the owner's order; the guaranteed minimum gives the same progress bound without outranking testing.

**Consequence.** A develop check now waits behind every test step, whatever its priority; a landing still goes
first. Existing ranks default to `test`, so nothing changes until a caller sets another class.
