# 2639: the sidebar scroll test jumps to the end

Decision: wait on a condition (settled extent and last link realised), not on elapsed time.
The test drew up to 400 times at 0.1 s each; a jump to the end takes a few passes. The run-loop
turn in `draw` no longer waits 0.1 s; see docs/stages/s2886.md for what was not verified.
