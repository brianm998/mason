# 2639: the sidebar scroll test jumps to the end

Decision: wait on a condition (settled extent and last link realised), not on elapsed time.
The test drew up to 400 times; a jump to the end takes a few passes. `draw` keeps its 0.1 s
run-loop turn because a zero-wait turn failed in CI. See docs/stages/s2886.md.
