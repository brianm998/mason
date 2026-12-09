# 1969: task graph card size is a fixed list of steps; vertical is a transpose

Status: accepted (task 2145).

Card size is one of 0.75, 1, 1.25, 1.5, 2, 2.5, 3 (a stored value snaps to the nearest), so "-" and
"+" have ends to disable. The vertical graph uses the daemon's slots and lanes unchanged: slot maps to
y and lane to x, with no re-layout in the client. Zone headings in a vertical graph are one row (icon
left of the text) so a one-slot zone at 0.75 still fits its row.
