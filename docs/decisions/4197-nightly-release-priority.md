# 4197. Share runners with owner and drained releases

Task 4293 revises the independent drain trigger in decision 4124.

Owner starts, plan starts and new builds from owner retries take priority.
They use the existing start path. The nightly scheduler waits while any of
them runs. A release-fix rebuild uses automatic capacity and keeps its own
start path.

In `on` mode a drained build may finish exactly at opening. To predict its
finish we use the same train history and one-hour fallback as the nightly
scheduler. Inside the window only the nightly scheduler acts on a drain.
An enabled timed or tested schedule for the same train takes precedence
so a second drain schedule cannot bypass its interval or tested commit.
After closing, the ordinary drain rules apply again.
