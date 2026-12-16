# 2639: the sidebar scroll test waits on a condition

Decision: stop on a settled extent and a realised last link, not on a fixed count, and drop the 0.1 s
wait per draw. A jump to the end does not realise the lazy list's last row, so the 400-point step stays.
See docs/stages/s2886.md.
