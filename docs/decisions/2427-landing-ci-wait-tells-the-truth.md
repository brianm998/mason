# 2427: a landing's CI wait reports data time and says when finished CI still waits

`updated_at_ms` of a progress record is the last change of its data; a heartbeat (a poll that
answered) moves `checked_at_ms` instead, which feeds the quiet clock but is never shown as "updated".
The clients get `updated_at_ms` and a `stale_after_ms` widened by the gap, so no wire field is added
and a polled step is still not called quiet. A verdict that is Pending while every run is over
carries its reason as data (`CiHeld`), not as a new verdict, and raises the alert `ci-held`, apart
from the stuck alerts diagnosis reads. A task in the landing queue never gets the quiet badge.
